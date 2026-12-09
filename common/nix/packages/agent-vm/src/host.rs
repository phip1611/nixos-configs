//! The `agent-vm` command.

use crate::banner::Banner;
use crate::forward::{self, Forward};
use crate::host_vm::Sandbox;
use crate::session::{self, Access, User};
use crate::shares::{self, Inputs, Share};
use crate::vm::{self, Filesystem, Plan, Vm};
use crate::{ports, vsock};
use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::IsTerminal;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::signal::unix::{SignalKind, signal};

/// Provided by the NixOS module: a nix-daemon proxy that connects as an
/// untrusted user. Without it, Nix is not available in the VM.
const NIX_DAEMON_SOCKET: &str = "/run/agent-vm/nix-daemon.socket";
/// How long the guest may take until its sshd accepts connections.
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum length of the project part of a VM's name. The VM's sockets are
/// in `$XDG_RUNTIME_DIR/agent-vm/<project>-<pid>/`, and Unix socket paths
/// have at most 107 bytes. With 24 and `/run/user/<uid>`, the longest path
/// has at most 80 bytes.
const MAX_NAME: usize = 24;

/// Runs a coding agent in an isolated microVM.
///
/// The current directory, or its Git repository, is shared read-write. All
/// other arguments are passed to the agent, e.g. `agent-vm --resume`.
#[derive(Debug, Parser)]
#[command(name = "agent-vm")]
struct Cli {
    /// The agent to run.
    #[arg(long, value_enum, default_value_t = Agent::Claude)]
    agent: Agent,
    /// Also share PATH read-only. Can be repeated.
    #[arg(long = "dir-ro", value_name = "PATH")]
    ro_dirs: Vec<PathBuf>,
    /// Also share PATH read-write. Can be repeated.
    #[arg(long = "dir-rw", value_name = "PATH")]
    rw_dirs: Vec<PathBuf>,
    /// Make the host's local TCP service on PORT reachable in the VM at
    /// 127.0.0.1:PORT, or at GUEST_PORT. Can be repeated.
    #[arg(long = "port", value_name = "PORT[:GUEST_PORT]")]
    forward_into_guest: Vec<Forward>,
    /// Make the VM's local TCP service on PORT reachable on the host at
    /// 127.0.0.1:PORT, or at HOST_PORT. Can be repeated.
    #[arg(long = "publish", value_name = "PORT[:HOST_PORT]")]
    forward_out_of_guest: Vec<Forward>,
    /// Allow SSH logins with the host's ssh-agent, e.g. `git push` via SSH.
    /// Without it, the agent only signs Git commits and tags.
    #[arg(long)]
    ssh: bool,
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
    Claude,
    Codex,
    Opencode,
}

impl Agent {
    /// The agent's command.
    fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
        }
    }
}

/// Everything about one session.
struct Session {
    /// The parsed command line.
    cli: Cli,
    /// The host user. The guest gets the same user.
    user: User,
    /// For logs and the systemd scope.
    name: String,
    /// Sockets, logs, and SSH keys of this VM. Removed when the VM stops,
    /// unless --debug.
    run_dir: PathBuf,
    /// The directory agent-vm was started in. The session starts there.
    cwd: PathBuf,
    /// The host directories that the guest mounts.
    shares: Vec<Share>,
    /// When agent-vm started, for the banner and the boot time.
    start: Instant,
}

/// Parses the command line, moves into the VM's scope, and runs the
/// session.
pub fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    forward::check(&cli.forward_into_guest, &cli.forward_out_of_guest)?;
    // The guest's PATH has the host user's tools, see `guest.nix`. Fail
    // before the VM boots.
    let agent = cli.agent.command();
    if !cli.shell && !in_path(agent) {
        bail!("{agent} is not installed on the host, but the VM uses the host's tools");
    }
    let cwd = std::env::current_dir()?.canonicalize()?;
    // The PID stays the same in the scope: `systemd-run --scope` execs.
    let name = format!(
        "{}-{}",
        project_name(&shares::project_dir(&cwd)),
        std::process::id()
    );
    vm::enter_scope(&name)?;
    // Single-threaded: PR_SET_PDEATHSIG in children refers to the thread
    // that spawned them, which must live as long as this process.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(run(cli, cwd, name))
}

/// Plans the shares and the run dir, runs the VM, and cleans up in any
/// case, also when a signal arrives.
async fn run(cli: Cli, cwd: PathBuf, name: String) -> Result<ExitCode> {
    let start = Instant::now();
    let user = current_user()?;

    let data_dir = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| user.home.join(".local/share"));
    let state_home = data_dir.join("agent-vm/home");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state_home)?;

    let shares = shares::plan(&Inputs {
        home: &user.home,
        state_home: &state_home,
        cwd: &cwd,
        ro_dirs: &cli.ro_dirs,
        rw_dirs: &cli.rw_dirs,
    })?;

    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let run_dir = Path::new(&runtime_dir).join("agent-vm").join(&name);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&run_dir)?;
    let session = Session {
        cli,
        user,
        name,
        run_dir,
        cwd,
        shares,
        start,
    };
    // Ctrl-C while booting, closing the terminal, or SIGTERM stop the VM:
    // dropping `run_vm()` kills all its processes, and the cleanup below
    // runs in any case. With a terminal, ssh puts it into raw mode, so
    // Ctrl-C goes to the VM instead.
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sighup = signal(SignalKind::hangup())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let result = tokio::select! {
        result = run_vm(&session) => result,
        _ = sigint.recv() => Ok(signal_exit(libc::SIGINT)),
        _ = sighup.recv() => Ok(signal_exit(libc::SIGHUP)),
        _ = sigterm.recv() => Ok(signal_exit(libc::SIGTERM)),
    };
    if session.cli.debug {
        eprintln!("agent-vm: logs in {}", session.run_dir.display());
    } else {
        let _ = fs::remove_dir_all(&session.run_dir);
    }
    result
}

/// Writes the guest's config, starts the VM, waits for the guest's sshd, and
/// runs the session over SSH. Returns the session's exit code.
async fn run_vm(s: &Session) -> Result<ExitCode> {
    let run_dir = &s.run_dir;
    let ssh_key = run_dir.join("ssh_key");
    let config_dir = run_dir.join("config");
    let hostname = format!("agent-vm-{}", project_name(&shares::project_dir(&s.cwd)));
    let nix_daemon_socket = Some(PathBuf::from(NIX_DAEMON_SOCKET)).filter(|p| p.exists());
    if nix_daemon_socket.is_none() {
        eprintln!(
            "agent-vm: Nix is not available in the VM: {NIX_DAEMON_SOCKET} is missing, \
             which the NixOS module provides"
        );
    }
    let tags = session::write(
        &config_dir,
        &s.user,
        &hostname,
        &shares::project_key(&s.cwd),
        &s.shares,
        &ssh_key,
        &Access {
            nix_daemon: nix_daemon_socket.is_some(),
            ssh: s.cli.ssh,
            forward_into_guest: &s.cli.forward_into_guest,
            forward_out_of_guest: &s.cli.forward_out_of_guest,
        },
    )?;

    let guest =
        PathBuf::from(std::env::var_os("AGENT_VM_GUEST").context("AGENT_VM_GUEST is not set")?);
    let kernel_params = fs::read_to_string(guest.join("kernel-params"))?;
    let mut filesystems = vec![
        Filesystem {
            tag: "nix-store".into(),
            dir: "/nix/store".into(),
            socket: run_dir.join("fs-nix-store.sock"),
            readonly: true,
            // Store paths never change.
            cache_fully: true,
        },
        Filesystem {
            tag: "config".into(),
            dir: config_dir.clone(),
            socket: run_dir.join("fs-config.sock"),
            readonly: true,
            cache_fully: false,
        },
    ];
    for (share, tag) in s.shares.iter().zip(tags) {
        filesystems.push(Filesystem {
            socket: run_dir.join(format!("fs-{tag}.sock")),
            tag,
            dir: share.host.clone(),
            readonly: !share.writable,
            cache_fully: share.rarely_changes,
        });
    }
    let vsock_path = run_dir.join("vsock.sock");
    let plan = Plan {
        name: s.name.clone(),
        vsock: vsock_path.clone(),
        log_dir: run_dir.clone(),
        filesystems,
        net_socket: run_dir.join("net.sock"),
        kernel: guest.join("kernel"),
        initrd: guest.join("initrd"),
        cmdline: format!("{} init={}/init", kernel_params.trim(), guest.display()),
        vcpus: host_cpus(),
        memory_mib: host_memory_mib(),
        uid: s.user.uid,
        gid: s.user.gid,
        ssh_auth_sock: std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from),
        allow_ssh: s.cli.ssh,
        known_hosts: s.user.home.join(".ssh/known_hosts"),
        nix_daemon_socket,
        forward_into_guest: s.cli.forward_into_guest.clone(),
        forward_out_of_guest: s.cli.forward_out_of_guest.clone(),
        sandbox: Sandbox {
            shares: s.shares.clone(),
            links: sandbox_links(&guest, &s.user),
        },
        console_log: s.cli.debug,
    };

    let banner = Banner::new(
        s.start,
        format!("{} CPUs · {} GiB", plan.vcpus, plan.memory_mib / 1024),
    );
    let writable: Vec<_> = s
        .shares
        .iter()
        .filter(|sh| {
            sh.writable && sh.host == sh.guest && sh.guest != Path::new(shares::SHARED_TMP)
        })
        .map(|sh| tilde(&sh.guest, &s.user.home))
        .collect();
    let mut vm = Vm::start(plan).await?;
    let result = async {
        if let Err(e) = wait_until_ready(&mut vm, &vsock_path, run_dir, &banner).await {
            banner.clear();
            return Err(e);
        }
        banner.ready(&summary(s, &writable));
        if s.cli.debug {
            eprintln!("agent-vm: ready after {:?}", s.start.elapsed());
        }
        run_ssh(s, &ssh_key, &vsock_path).await
    }
    .await;
    vm.stop().await;
    result
}

/// The ready line's summary: writable directories, port forwards, and
/// whether SSH logins are allowed.
fn summary(s: &Session, writable: &[String]) -> String {
    let mut out = format!("writable: {}", writable.join(", "));
    let forwards: Vec<_> = (s.cli.forward_into_guest.iter())
        .map(|f| format!("host {} -> VM {}", f.service, f.listen))
        .chain(
            (s.cli.forward_out_of_guest.iter())
                .map(|f| format!("VM {} -> host {}", f.service, f.listen)),
        )
        .collect();
    if !forwards.is_empty() {
        out.push_str(&format!(" · ports: {}", forwards.join(", ")));
    }
    if s.cli.ssh {
        out.push_str(" · SSH logins");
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
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The end of the VM's logs, for error messages.
fn log_tails(run_dir: &Path) -> String {
    let mut out = String::new();
    for log in ["cloud-hypervisor.log", "console.log"] {
        let content = fs::read_to_string(run_dir.join(log)).unwrap_or_default();
        let lines: Vec<_> = content.lines().collect();
        let tail = &lines[lines.len().saturating_sub(15)..];
        out.push_str(&format!("--- {log}\n{}\n", tail.join("\n")));
    }
    out
}

/// Runs the agent, a shell, or a command in the guest via SSH over vsock, in
/// the current directory. Returns its exit code.
async fn run_ssh(s: &Session, key: &Path, vsock_path: &Path) -> Result<ExitCode> {
    let exe = std::env::current_exe()?;
    let proxy = format!(
        "ProxyCommand={} __vsock-connect {} {}",
        exe.display(),
        vsock_path.display(),
        ports::SSH
    );
    let cli = &s.cli;
    let mut remote = format!("cd -- {} && exec", quote(s.cwd.as_os_str())?);
    match (cli.shell, cli.args.is_empty()) {
        (false, _) => {
            remote.push(' ');
            remote.push_str(cli.agent.command());
        }
        (true, true) => remote.push_str(r#" "$SHELL" -l"#),
        (true, false) => {}
    }
    for arg in &cli.args {
        remote.push(' ');
        remote.push_str(&quote(arg)?);
    }

    let log_level = if cli.debug {
        "LogLevel=DEBUG1"
    } else {
        "LogLevel=ERROR"
    };
    let known_hosts = format!(
        "UserKnownHostsFile={}",
        key.with_file_name("known_hosts").display()
    );
    // `-F /dev/null`: no user or system ssh config. The terminal's color
    // support goes to the agent, as on the host.
    let mut cmd = Command::new("ssh");
    cmd.args(["-F", "/dev/null", "-i"]).arg(key);
    for opt in [
        log_level,
        "IdentityAgent=none",
        "StrictHostKeyChecking=yes",
        "SendEnv=COLORTERM",
        &known_hosts,
        &proxy,
    ] {
        cmd.args(["-o", opt]);
    }
    cmd.arg(if std::io::stdin().is_terminal() {
        "-t"
    } else {
        "-T"
    })
    .arg(format!("{}@{}", s.user.name, session::SSH_HOST_ALIAS))
    .arg("--")
    .arg(remote);
    let status = cmd
        .kill_on_drop(true)
        .status()
        .await
        .context("cannot run ssh")?;
    Ok(match status.code() {
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => signal_exit(status.signal().unwrap_or(0)),
    })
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
    let name = std::env::var("USER").context("USER is not set")?;
    let home =
        PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).canonicalize()?;
    Ok(User {
        name,
        uid,
        gid,
        home,
    })
}

/// The symlinks that the guest's PATH needs: its own system, and the host
/// user's profile and system, see `guest-setup.sh`.
fn sandbox_links(guest: &Path, user: &User) -> Vec<(PathBuf, PathBuf)> {
    let profile = PathBuf::from(format!("/etc/profiles/per-user/{}", user.name));
    [
        (guest.canonicalize().ok(), "/run/current-system".into()),
        (profile.canonicalize().ok(), profile),
        (
            fs::canonicalize("/run/current-system").ok(),
            "/run/agent-vm/host-system".into(),
        ),
    ]
    .into_iter()
    .filter_map(|(target, link)| Some((target?, link)))
    .collect()
}

/// Whether `command` is in the host's PATH.
fn in_path(command: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(command).is_file()))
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
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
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
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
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
    fn memory_mib_falls_back_to_4_gib() {
        assert_eq!(memory_mib("MemFree: 8123456 kB\n"), 4096);
    }

    /// The agent's own options must reach the agent, not clap.
    #[test]
    fn claude_arguments_pass_through() {
        let cli = Cli::try_parse_from(["agent-vm", "--dir-ro", "/a", "--resume", "-p", "hi"])
            .expect("unknown options should be passed to the agent");
        assert_eq!(cli.ro_dirs, [PathBuf::from("/a")]);
        assert_eq!(cli.args, ["--resume", "-p", "hi"]);
    }

    #[test]
    fn port_forwards_parse() {
        let cli = Cli::try_parse_from(["agent-vm", "--port", "5432", "--publish", "3000:8080"])
            .expect("port forwards should parse");
        assert_eq!(cli.forward_into_guest[0].listen, 5432);
        assert_eq!(cli.forward_out_of_guest[0].listen, 8080);
    }
}
