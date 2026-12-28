//! The `agent-vm` command.

use crate::banner::Banner;
use crate::run_dir::RunDir;
use crate::session::{self, User};
use crate::shares::{self, Inputs, Share};
use crate::vm::{self, Filesystem, Plan, Vm};
use crate::{codex, journal, ports, scratch, vsock};
use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, ValueEnum};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, IsTerminal};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::runtime;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::time::{sleep, timeout};

/// The nix-daemon proxy of the NixOS module. The nix-daemon decides per
/// connection whether it trusts the client, by the user ID of the process
/// that connects. The proxy connects as its own user, which must not be in
/// `trusted-users`. `nix_daemon()` checks that.
const NIX_DAEMON_PROXY: &str = "/run/agent-vm/nix-daemon.socket";
/// The host's nix-daemon. Cloud Hypervisor connects to it for the guest, as
/// the user who runs agent-vm, so the guest is as trusted as this user. See
/// `nix_daemon()`.
const HOST_NIX_DAEMON: &str = "/nix/var/nix/daemon-socket/socket";
/// How long the guest may take until its sshd accepts connections.
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long ssh may take to end after a forwarded signal, before agent-vm
/// kills it.
const SSH_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Maximum length of the project part of a VM's name. The VM's sockets are
/// in `$XDG_RUNTIME_DIR/agent-vm/<project>-<pid>/`, and Unix socket paths
/// have at most 107 bytes. With 24 and `/run/user/<uid>`, the longest path
/// has at most 80 bytes.
const MAX_NAME: usize = 24;
/// The environment variable with agent-vm's arguments, for the agent in the
/// VM, see `guest-AGENTS.md`. The guest's sshd accepts it, see `guest.nix`.
const ARGS_ENV: &str = "AGENT_VM_ARGS";

/// Runs a coding agent in an isolated microVM.
///
/// The current directory, or its Git repository, is shared read-write. All
/// other arguments are passed to the agent, e.g. `agent-vm --agent claude --resume`.
#[derive(Debug, Parser)]
#[command(name = "agent-vm")]
struct Cli {
    /// The agent to run.
    #[arg(long, value_enum)]
    agent: Agent,
    /// Also share PATH read-only. Can be repeated.
    #[arg(long = "dir-ro", value_name = "PATH")]
    ro_dirs: Vec<PathBuf>,
    /// Also share PATH read-write. Can be repeated.
    #[arg(long = "dir-rw", value_name = "PATH")]
    rw_dirs: Vec<PathBuf>,
    /// Allow all SSH logins with the host's ssh-agent, e.g. `ssh HOST`.
    /// Without it, it only signs Git commits and tags, and logins as `git`,
    /// e.g. `git push` via SSH.
    #[arg(long)]
    ssh_hosts: bool,
    /// Let the VM build with the host's nix-daemon, as an untrusted user.
    /// Builds run on the host, see SECURITY.md.
    #[arg(long)]
    nix: bool,
    /// Don't let the agent paste images from the host's clipboard.
    #[arg(long)]
    no_clipboard: bool,
    /// Start a shell instead of the agent. ARGS are run as a command instead.
    #[arg(long)]
    shell: bool,
    /// Show SSH details and keep the VM's logs.
    #[arg(long)]
    debug: bool,
    /// Arguments for the agent, or the command to run with --shell.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<OsString>,
}

/// The supported agents. Like all tools, they come from the host.
#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
enum Agent {
    /// Anthropic's Claude Code.
    Claude,
    /// OpenAI's Codex.
    Codex,
}

impl Agent {
    /// The agent's command.
    fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

/// Everything about one session.
struct Session {
    /// The parsed command line.
    cli: Cli,
    /// The host user. The guest gets the same user.
    user: User,
    /// For logs and the run dir.
    name: String,
    /// Sockets, logs, and SSH keys of this VM.
    run_dir: RunDir,
    /// The directory agent-vm was started in. The session starts there.
    cwd: PathBuf,
    /// The host directories that the guest mounts.
    shares: Vec<Share>,
    /// The guest's scratch disk, already deleted. Keeps the file alive until
    /// the VM stops, see `scratch::create()`.
    scratch_disk: File,
    /// When agent-vm started, for the banner and the boot time.
    start: Instant,
}

/// Parses the command line, lowers the priority, and runs the session.
pub(crate) fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    // The guest's PATH has the host user's tools, see `guest.nix`. Fail
    // before the VM boots.
    let agent = cli.agent.command();
    if !cli.shell && !in_path(agent) {
        bail!("{agent} is not installed on the host, but the VM uses the host's tools");
    }
    let cwd = env::current_dir()?.canonicalize()?;
    let name = format!(
        "{}-{}",
        project_name(&shares::project_dir(&cwd)),
        process::id()
    );
    vm::lower_priority()?;
    // Single-threaded: PR_SET_PDEATHSIG in children refers to the thread
    // that spawned them, which must live as long as this process.
    let rt = runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(run(cli, cwd, name))
}

/// Plans the shares and the run dir, runs the VM, and cleans up in any
/// case, also when a signal arrives.
async fn run(cli: Cli, cwd: PathBuf, name: String) -> Result<ExitCode> {
    let start = Instant::now();
    let user = current_user()?;

    let data_dir =
        env::var_os("XDG_DATA_HOME").map_or_else(|| user.home.join(".local/share"), PathBuf::from);
    let state_home = data_dir.join("agent-vm/home");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state_home)?;

    let inputs = Inputs {
        home: &user.home,
        state_home: &state_home,
        cwd: &cwd,
        ro_dirs: &cli.ro_dirs,
        rw_dirs: &cli.rw_dirs,
    };
    let shares = shares::plan(&inputs)?;
    journal::log(&name, &shares::describe_project(&cwd));
    if shares::project_key(&cwd).is_none() {
        let msg = "not importing Claude sessions: the project's path is too long";
        eprintln!("agent-vm: {msg}");
        journal::log(&name, msg);
    }
    let cache_dir =
        env::var_os("XDG_CACHE_HOME").map_or_else(|| user.home.join(".cache"), PathBuf::from);
    let scratch_disk = scratch::create(&cache_dir.join("agent-vm"), &name).await?;

    let runtime_dir = env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let run_dir = RunDir::create(&Path::new(&runtime_dir).join("agent-vm"), &name, cli.debug)?;
    let session = Session {
        cli,
        user,
        name,
        run_dir,
        cwd,
        shares,
        scratch_disk,
        start,
    };
    // Ctrl-C while booting, closing the terminal, or SIGTERM stop the VM,
    // see `run_vm()`. Dropping the session cleans up in any case.
    let mut signals = Signals::new()?;
    let result = run_vm(&session, &mut signals).await;
    log_seccomp_violations(&session);
    if let Err(e) = &result {
        // Only the first line: boot errors append the logs' tails.
        let error = format!("{e:#}");
        let first = error.lines().next().unwrap_or_default();
        journal::log(&session.name, &format!("failed: {first}"));
    }
    result
}

/// Shows the system call that Cloud Hypervisor stopped for, if any, and
/// logs it to the journal. Its log is in the run dir, which goes away
/// without `--debug`. The VM must be stopped, so that the log is complete.
fn log_seccomp_violations(session: &Session) {
    let log = fs::read_to_string(session.run_dir.join(vm::CH_LOG)).unwrap_or_default();
    for line in log.lines().filter(|l| l.contains(vm::SECCOMP_VIOLATION)) {
        eprintln!("agent-vm: Cloud Hypervisor stopped: {line}");
        journal::log(&session.name, line);
    }
}

/// Writes the guest's config, starts the VM, waits for the guest's sshd, and
/// runs the session over SSH. Returns the session's exit code.
async fn run_vm(session: &Session, signals: &mut Signals) -> Result<ExitCode> {
    let ssh_key = session.run_dir.join("ssh_key");
    let config_dir = session.run_dir.join("config");
    let hostname = format!(
        "agent-vm-{}",
        project_name(&shares::project_dir(&session.cwd))
    );
    let nix_daemon = match session.cli.nix {
        true => Some(
            nix_daemon()
                .await
                .map_err(|reason| anyhow!("cannot use Nix in the VM: {reason}"))?,
        ),
        false => None,
    };
    let tags = session::write(
        &config_dir,
        &session.user,
        &hostname,
        &shares::project_key(&session.cwd).unwrap_or_default(),
        &session.shares,
        &ssh_key,
        nix_daemon.is_some(),
    )?;
    codex::copy_sessions(
        &session.user.home,
        &session.cwd,
        &config_dir.join("codex-sessions"),
    )?;

    let guest = PathBuf::from(env::var_os("AGENT_VM_GUEST").context("AGENT_VM_GUEST is not set")?);
    let kernel_params = fs::read_to_string(guest.join("kernel-params"))?;
    let mut filesystems = vec![
        Filesystem {
            tag: "nix-store".into(),
            dir: "/nix/store".into(),
            socket: session.run_dir.join("fs-nix-store.sock"),
            readonly: true,
            // Store paths never change.
            cache_fully: true,
        },
        Filesystem {
            tag: "config".into(),
            dir: config_dir.clone(),
            socket: session.run_dir.join("fs-config.sock"),
            readonly: true,
            cache_fully: false,
        },
    ];
    for (share, tag) in session.shares.iter().zip(tags) {
        filesystems.push(Filesystem {
            socket: session.run_dir.join(format!("fs-{tag}.sock")),
            tag,
            dir: share.host.clone(),
            readonly: !share.writable,
            cache_fully: share.rarely_changes,
        });
    }
    let vsock_path = session.run_dir.join("vsock.sock");
    let plan = Plan {
        name: session.name.clone(),
        vsock: vsock_path.clone(),
        log_dir: session.run_dir.to_path_buf(),
        filesystems,
        net_socket: session.run_dir.join("net.sock"),
        kernel: guest.join("kernel"),
        initrd: guest.join("initrd"),
        cmdline: format!("{} init={}/init", kernel_params.trim(), guest.display()),
        vcpus: host_cpus(),
        memory_mib: host_memory_mib(),
        uid: session.user.uid,
        gid: session.user.gid,
        ssh_auth_sock: env::var_os("SSH_AUTH_SOCK").map(PathBuf::from),
        allow_all_ssh: session.cli.ssh_hosts,
        known_hosts: session.user.home.join(".ssh/known_hosts"),
        nix_daemon_socket: nix_daemon.map(PathBuf::from),
        clipboard: !session.cli.no_clipboard,
        scratch_disk: session.scratch_disk.as_raw_fd(),
        console_log: session.cli.debug,
    };

    journal::log(
        &session.name,
        &format!(
            "starting: {} vCPUs, {} MiB, Nix: {}, shares: {}",
            plan.vcpus,
            plan.memory_mib,
            nix_daemon.unwrap_or("none"),
            describe_shares(session)
        ),
    );
    let banner = Banner::new(
        session.start,
        format!("{} CPUs · {} GiB", plan.vcpus, plan.memory_mib / 1024),
    );
    let writable: Vec<_> = session
        .shares
        .iter()
        .filter(|sh| {
            sh.writable && sh.host == sh.guest && sh.guest != Path::new(shares::SHARED_TMP)
        })
        .map(|sh| tilde(&sh.guest, &session.user.home))
        .collect();
    // A signal during boot drops the VM, which kills all its processes.
    let boot = async {
        let mut vm = Vm::start(plan).await?;
        wait_until_ready(&mut vm, &vsock_path, &session.run_dir, &banner).await?;
        anyhow::Ok(vm)
    };
    let vm = tokio::select! {
        vm = boot => vm,
        signal = signals.recv() => {
            banner.clear();
            journal::log(&session.name, &format!("signal {signal} during boot"));
            return Ok(signal_exit(signal));
        }
    };
    let vm = vm.inspect_err(|_| banner.clear())?;
    banner.ready(&summary(session, &writable));
    let ready = format!("ready after {:.2?}", session.start.elapsed());
    journal::log(&session.name, &ready);
    if session.cli.debug {
        eprintln!("agent-vm: {ready}");
    }
    let result = run_ssh(session, &ssh_key, &vsock_path, signals).await;
    vm.stop().await;
    result
}

/// The ready line's summary: writable directories, whether all SSH logins
/// are allowed, and whether the VM has Nix.
fn summary(session: &Session, writable: &[String]) -> String {
    let mut out = format!("writable: {}", writable.join(", "));
    if session.cli.ssh_hosts {
        out.push_str(" · all SSH logins");
    }
    if session.cli.nix {
        out.push_str(" · Nix");
    }
    out
}

/// Waits until the guest's sshd accepts vsock connections. Fails if the VM
/// stops or doesn't boot in time.
async fn wait_until_ready(
    vm: &mut Vm,
    vsock_path: &Path,
    run_dir: &Path,
    banner: &Banner,
) -> Result<()> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        banner.tick();
        if let Some(status) = vm.try_wait()? {
            bail!(
                "the VM stopped during boot ({status})\n{}",
                log_tails(run_dir)
            );
        }
        if vsock::connect(vsock_path, ports::SSH).is_ok() {
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("the VM did not boot in time\n{}", log_tails(run_dir));
        }
        sleep(Duration::from_millis(10)).await;
    }
}

/// The last lines of Cloud Hypervisor's log and of the guest's console, for
/// boot errors. Without `--debug`, agent-vm removes the run dir with the
/// full logs when it exits, so this is all that remains of them. The
/// console is only logged with `--debug`.
fn log_tails(run_dir: &Path) -> String {
    let mut out = String::new();
    for log in [vm::CH_LOG, vm::CONSOLE_LOG] {
        let content = fs::read_to_string(run_dir.join(log)).unwrap_or_default();
        let lines: Vec<_> = content.lines().collect();
        let tail = &lines[lines.len().saturating_sub(15)..];
        out.push_str(&format!("--- {log}\n{}\n", tail.join("\n")));
    }
    out
}

/// Runs the agent, a shell, or a command in the guest via SSH over vsock, in
/// the current directory. Returns its exit code.
async fn run_ssh(
    session: &Session,
    key: &Path,
    vsock_path: &Path,
    signals: &mut Signals,
) -> Result<ExitCode> {
    let exe = env::current_exe()?;
    let proxy = format!(
        "ProxyCommand={} __vsock-connect {} {}",
        exe.display(),
        vsock_path.display(),
        ports::SSH
    );
    // Start in the shared cwd, same path as on the host, without an extra shell.
    let mut remote = format!("cd -- {} && exec", quote(session.cwd.as_os_str())?);
    match (session.cli.shell, session.cli.args.is_empty()) {
        (false, _) => {
            remote.push(' ');
            remote.push_str(session.cli.agent.command());
        }
        (true, true) => remote.push_str(r#" "$SHELL" -l"#),
        (true, false) => {}
    }
    for arg in &session.cli.args {
        remote.push(' ');
        remote.push_str(&quote(arg)?);
    }

    let log_level = if session.cli.debug {
        "LogLevel=DEBUG1"
    } else {
        "LogLevel=ERROR"
    };
    let known_hosts = format!(
        "UserKnownHostsFile={}",
        key.with_file_name("known_hosts").display()
    );
    // `-F /dev/null`: no user or system ssh config. The terminal's color
    // support goes to the agent, as on the host, and so do agent-vm's
    // arguments, so that it knows how the VM was started.
    let mut cmd = Command::new("ssh");
    cmd.args(["-F", "/dev/null", "-i"]).arg(key);
    for opt in [
        log_level,
        "IdentityAgent=none",
        "StrictHostKeyChecking=yes",
        "SendEnv=COLORTERM",
        &format!("SendEnv={ARGS_ENV}"),
        &known_hosts,
        &proxy,
        "ProxyUseFdpass=yes",
    ] {
        cmd.args(["-o", opt]);
    }
    cmd.arg(if io::stdin().is_terminal() {
        "-t"
    } else {
        "-T"
    })
    .arg(format!("{}@{}", session.user.name, session::SSH_HOST_ALIAS))
    .arg("--")
    .arg(remote)
    .env(ARGS_ENV, invocation(env::args_os().skip(1)));
    let mut ssh = cmd.kill_on_drop(true).spawn().context("cannot run ssh")?;
    let status = tokio::select! {
        status = ssh.wait() => status?,
        // With a terminal, ssh puts it into raw mode, so Ctrl-C goes to the
        // VM instead. ssh restores the terminal when it ends on a signal,
        // which it can't after the SIGKILL from `kill_on_drop`.
        signal = signals.recv() => {
            if let Some(pid) = ssh.id() {
                // SAFETY: plain syscall. ssh isn't reaped yet, so the PID is
                // still its own.
                unsafe { libc::kill(pid as libc::pid_t, signal) };
            }
            let _ = timeout(SSH_EXIT_TIMEOUT, ssh.wait()).await;
            log_end(session, &format!("signal {signal}"));
            return Ok(signal_exit(signal));
        }
    };
    log_end(session, &status.to_string());
    Ok(match status.code() {
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => signal_exit(status.signal().unwrap_or(0)),
    })
}

/// The nix-daemon socket for the guest, or why it gets none.
///
/// A trusted user can change what the host runs, e.g. by importing unsigned
/// store paths or by turning off the build sandbox. So the guest must always
/// be untrusted: via the proxy, or via the host's daemon if it doesn't trust
/// the user. The daemon itself answers whether it trusts the connection,
/// which also covers groups and `*` in `trusted-users`.
async fn nix_daemon() -> Result<&'static str, &'static str> {
    let socket = if Path::new(NIX_DAEMON_PROXY).exists() {
        NIX_DAEMON_PROXY
    } else if Path::new(HOST_NIX_DAEMON).exists() {
        HOST_NIX_DAEMON
    } else {
        return Err("the host has no nix-daemon");
    };
    let output = Command::new("nix")
        .args(["--extra-experimental-features", "nix-command"])
        .args(["store", "info", "--json", "--store"])
        .arg(format!("unix://{socket}"))
        .stderr(Stdio::null())
        .output()
        .await;
    match output {
        Ok(out) if out.status.success() && reports_untrusted(&out.stdout) => Ok(socket),
        Ok(out) if out.status.success() && socket == NIX_DAEMON_PROXY => Err(
            "the nix-daemon trusts the nix-daemon proxy of agent-vm's NixOS module, check \
             `trusted-users`",
        ),
        Ok(out) if out.status.success() => Err(
            "the nix-daemon trusts you, and the nix-daemon proxy of agent-vm's NixOS module is \
             missing",
        ),
        _ => Err("`nix store info` failed"),
    }
}

/// Whether the JSON of `nix store info --json` says that the daemon doesn't
/// trust the user. Anything else, e.g. a format change, counts as trusted.
fn reports_untrusted(json: &[u8]) -> bool {
    let json: String = String::from_utf8_lossy(json)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    json.contains(r#""trusted":false"#)
}

/// Logs how and when the session ended.
fn log_end(session: &Session, how: &str) {
    let msg = format!("ended after {:.1?}: {how}", session.start.elapsed());
    journal::log(&session.name, &msg);
}

/// The shares for the journal, e.g. `~/project rw, ~/.rustup ro`.
fn describe_shares(session: &Session) -> String {
    let home = &session.user.home;
    let shares: Vec<_> = session
        .shares
        .iter()
        .map(|sh| {
            let mut out = tilde(&sh.host, home);
            if sh.guest != sh.host {
                out.push_str(&format!(" at {}", sh.guest.display()));
            }
            out.push_str(if sh.writable { " rw" } else { " ro" });
            out
        })
        .collect();
    shares.join(", ")
}

/// The shell's exit code for a process killed by `signal`.
///
/// Shells report a process that a signal killed with the exit code 128 plus the
/// signal number, e.g. 130 after Ctrl+C (SIGINT). agent-vm does the same when
/// it or the process it waits for stops because of a signal, so that callers
/// can tell an interruption from an error.
fn signal_exit(signal: i32) -> ExitCode {
    ExitCode::from(128 + signal as u8)
}

/// The signals that end a session: Ctrl-C, closing the terminal, and
/// SIGTERM. They are buffered from creation on, so none gets lost between
/// two `recv()` calls.
struct Signals {
    interrupt: Signal,
    hangup: Signal,
    terminate: Signal,
}

impl Signals {
    fn new() -> Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            hangup: signal(SignalKind::hangup())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    /// Waits for the next signal and returns its number.
    async fn recv(&mut self) -> libc::c_int {
        tokio::select! {
            _ = self.interrupt.recv() => libc::SIGINT,
            _ = self.hangup.recv() => libc::SIGHUP,
            _ = self.terminate.recv() => libc::SIGTERM,
        }
    }
}

/// The arguments as a shell would show them: quoted only where needed.
fn invocation(args: impl Iterator<Item = OsString>) -> String {
    let args: Vec<_> = args
        .map(|arg| {
            let arg = arg.to_string_lossy().into_owned();
            let plain = |c: char| c.is_ascii_alphanumeric() || "-_./=:,+@~".contains(c);
            match !arg.is_empty() && arg.chars().all(plain) {
                true => arg,
                false => session::shell_quote(&arg),
            }
        })
        .collect();
    args.join(" ")
}

/// Quotes an argument for the guest's shell.
fn quote(arg: &OsStr) -> Result<String> {
    let arg = arg
        .to_str()
        .with_context(|| format!("argument is not UTF-8: {arg:?}"))?;
    Ok(session::shell_quote(arg))
}

/// The user who runs agent-vm. The guest gets the same user.
fn current_user() -> Result<User> {
    // SAFETY: plain syscalls.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let name = env::var("USER").context("USER is not set")?;
    let home = env::var_os("HOME").context("HOME is not set")?;
    let home = Path::new(&home).canonicalize()?;
    Ok(User {
        name,
        uid,
        gid,
        home,
    })
}

/// Whether `command` is in the host's PATH.
fn in_path(command: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(command).is_file()))
}

/// Shows paths in the home directory as `~/...`.
fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The name of a directory, usable in host and unit names.
fn project_name(dir: &Path) -> String {
    dir.file_name()
        .map_or_default(|n| n.to_string_lossy().into_owned())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(MAX_NAME)
        .collect()
}

fn host_cpus() -> u32 {
    thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

/// The host's RAM, rounded down to 128 MiB. The guest doesn't see swap.
fn host_memory_mib() -> u64 {
    memory_mib(&fs::read_to_string("/proc/meminfo").unwrap_or_default())
}

/// `MemTotal` of `/proc/meminfo` in MiB, rounded down to 128 MiB. 4 GiB if
/// it is missing.
fn memory_mib(meminfo: &str) -> u64 {
    const ALIGN_MIB: u64 = 128;
    let kib: u64 = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(4 * 1024 * 1024);
    (kib / 1024) / ALIGN_MIB * ALIGN_MIB
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `MemTotal` is in KiB. 31886 MiB are rounded down to 249 * 128 MiB.
    #[test]
    fn memory_mib_parses_meminfo() {
        let meminfo = "MemTotal:       32651804 kB\n\
                       MemFree:         8123456 kB\n\
                       MemAvailable:   20123456 kB\n";
        assert_eq!(memory_mib(meminfo), 31_872);
    }

    #[test]
    fn only_untrusted_is_untrusted() {
        assert!(reports_untrusted(br#"{"trusted":false,"url":"daemon"}"#));
        assert!(reports_untrusted(b"{\"trusted\": false}\n"));
        assert!(!reports_untrusted(br#"{"trusted":true,"url":"daemon"}"#));
        assert!(!reports_untrusted(br#"{"url":"local"}"#));
        assert!(!reports_untrusted(b""));
    }

    #[test]
    fn invocation_quotes_only_where_needed() {
        let args = ["--agent", "claude", "--dir-ro", "/a b", "-p", "it's", ""];
        assert_eq!(
            invocation(args.into_iter().map(OsString::from)),
            r"--agent claude --dir-ro '/a b' -p 'it'\''s' ''"
        );
    }

    #[test]
    fn memory_mib_falls_back_to_4_gib() {
        assert_eq!(memory_mib("MemFree: 8123456 kB\n"), 4096);
    }

    /// The agent's own options must reach the agent, not clap.
    #[test]
    fn agent_arguments_pass_through() {
        let cli = Cli::try_parse_from([
            "agent-vm", "--agent", "claude", "--dir-ro", "/a", "--resume", "-p", "hi",
        ])
        .expect("unknown options should be passed to the agent");
        assert_eq!(cli.ro_dirs, [PathBuf::from("/a")]);
        assert_eq!(cli.args, ["--resume", "-p", "hi"]);
    }
}
