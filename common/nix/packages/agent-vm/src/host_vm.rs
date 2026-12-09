//! `host-vm`: runs VMs on the host instead of nested in the guest.
//!
//! The guest's `host-vm` command sends a program (e.g. Cloud Hypervisor,
//! QEMU, or a custom build of them), its arguments, the working directory,
//! and the environment via vsock. The host runs it in a bubblewrap sandbox
//! that sees what the guest sees: the shares at their guest paths,
//! `/nix/store` read-only, and `/dev/kvm`. The sandbox has no capabilities,
//! can't create user namespaces, and a seccomp filter refuses syscalls that
//! kernel exploits often use.
//!
//! For networking tests, all sandboxes of one agent VM share a private
//! network with the tap devices `TAPS`. It has no other network, and it
//! ends with agent-vm. It's a user and network namespace that an
//! unprivileged `unshare` creates, which the sandboxes join. The output goes back to
//! the guest, which writes the log. When the guest's command ends, the host
//! kills the sandbox.
//!
//! Protocol: the guest sends three lists of strings (the working directory,
//! the command line, and the environment), each as a `u32` count followed
//! by `u32`-length-prefixed strings. The host answers with frames: a kind
//! byte, a `u32` length, and the data.

use crate::shares::Share;
use crate::{journal, ports, vsock};
use anyhow::{Context, Result, bail};
use clap::Parser;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::{Child, Command};

/// Output of the program, stdout and stderr.
const OUTPUT: u8 = 1;
/// A line for `host-vm -v`.
const INFO: u8 = 2;
/// The program's exit code, as `i32`. The last frame.
const EXIT: u8 = 3;
/// Why the program couldn't start. The last frame.
const ERROR: u8 = 4;
/// The most strings in one list of a request. Limits memory use for
/// malicious requests.
const MAX_STRINGS: u32 = 64 * 1024;
/// The most bytes of all strings of a request, for the same reason.
const MAX_REQUEST: usize = 4 * 1024 * 1024;
/// Where `host-vm` writes logs by default, below the shared `/tmp`.
const LOG_DIR: &str = "/tmp/agent-vm/host-vms";
/// The tap devices of the private network and their addresses on the host
/// side, each in a /26. They are the same as on hosts with
/// `phip1611.common.system.dev-test-taps`, so that VM configs work in both
/// places. TEST-NET-1 (192.0.2.0/24) [0] is reserved for documentation and
/// never clashes with a real network.
///
/// [0]: https://www.rfc-editor.org/rfc/rfc5737
const TAPS: [(&str, &str); 4] = [
    ("tap0", "192.0.2.1"),
    ("tap1", "192.0.2.65"),
    ("tap2", "192.0.2.129"),
    ("tap3", "192.0.2.193"),
];

/// What the sandbox sees, as in the guest.
#[derive(Clone)]
pub struct Sandbox {
    /// Mounted at their guest paths.
    pub shares: Vec<Share>,
    /// Symlinks as `(target, link)`, e.g. the guest's `/run/current-system`,
    /// so that the guest's PATH works.
    pub links: Vec<(PathBuf, PathBuf)>,
}

/// The private network of one agent VM, see the module docs.
struct Network {
    /// Keeps the namespaces alive, and kills them on drop.
    _holder: Child,
    /// The user namespace in which the user owns the taps.
    user_ns: OwnedFd,
    /// The network namespace with the taps.
    net_ns: OwnedFd,
}

impl Network {
    async fn start() -> Result<Self> {
        // The user is root in the new namespaces, but only there. The tap
        // devices belong to that root, which is the user outside, so that
        // the sandboxes can use them.
        let mut script = String::from("set -eu\nip link set lo up\n");
        // Let VMs on different taps reach each other, and ping work
        // without capabilities.
        script += "echo 1 > /proc/sys/net/ipv4/ip_forward\n";
        script += "echo '0 0' > /proc/sys/net/ipv4/ping_group_range\n";
        for (tap, address) in TAPS {
            script += &format!(
                "ip tuntap add {tap} mode tap multi_queue user 0\n\
                 ip address add {address}/26 dev {tap}\n\
                 ip link set {tap} up\n"
            );
        }
        script += "echo ready\nexec sleep infinity\n";

        let mut cmd = Command::new("unshare");
        cmd.args(["--user", "--map-root-user", "--net", "--", "sh", "-c"])
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // SAFETY: only async-signal-safe calls.
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut holder = cmd.spawn().context("cannot run unshare")?;
        let mut line = String::new();
        let stdout = holder.stdout.take().context("no stdout")?;
        BufReader::new(stdout).read_line(&mut line).await?;
        if line != "ready\n" {
            let mut error = String::new();
            let mut stderr = holder.stderr.take().context("no stderr")?;
            stderr.read_to_string(&mut error).await?;
            bail!("cannot create the private network: {}", error.trim());
        }
        let pid = holder.id().context("unshare ended")?;
        let ns =
            |name| -> Result<OwnedFd> { Ok(File::open(format!("/proc/{pid}/ns/{name}"))?.into()) };
        Ok(Self {
            user_ns: ns("user")?,
            net_ns: ns("net")?,
            _holder: holder,
        })
    }
}

/// Serves the guest's `host-vm` requests. Errors go to the journal.
pub fn serve(name: &str, vsock_path: &Path, sandbox: Sandbox) -> Result<()> {
    let listener = UnixListener::bind(vsock::listener_path(vsock_path, ports::HOST_VM))?;
    let (name, sandbox) = (name.to_owned(), Arc::new(sandbox));
    tokio::spawn(async move {
        let network = Network::start().await.map_err(|e| {
            journal::log(&name, &format!("host-vm: {e:#}"));
            format!("{e:#}")
        });
        let network = Arc::new(network);
        while let Ok((stream, _)) = listener.accept().await {
            let (name, sandbox, network) = (name.clone(), sandbox.clone(), network.clone());
            tokio::spawn(async move {
                if let Err(e) = handle(&name, stream, &sandbox, &network).await {
                    journal::log(&name, &format!("host-vm: {e:#}"));
                }
            });
        }
    });
    Ok(())
}

/// Runs one program in the sandbox and streams its output to the guest.
async fn handle(
    name: &str,
    stream: tokio::net::UnixStream,
    sandbox: &Sandbox,
    network: &Result<Network, String>,
) -> Result<()> {
    let (mut rx, mut tx) = stream.into_split();
    let mut budget = MAX_REQUEST;
    let cwd = read_list(&mut rx, &mut budget).await?;
    let argv = read_list(&mut rx, &mut budget).await?;
    let env = read_list(&mut rx, &mut budget).await?;
    let ([cwd], [program, ..]) = (cwd.as_slice(), argv.as_slice()) else {
        bail!("invalid request");
    };
    let (cwd, program) = (PathBuf::from(cwd), PathBuf::from(program));
    for path in [&cwd, &program] {
        if !visible(path, &sandbox.shares) {
            let msg = format!(
                "{} doesn't exist on the host: only /nix/store and the shared \
                 directories do, e.g. /tmp/agent-vm",
                path.display()
            );
            send(&mut tx, ERROR, msg.as_bytes()).await?;
            return Ok(());
        }
    }
    let network = match network {
        Ok(network) => network,
        Err(e) => {
            send(&mut tx, ERROR, e.as_bytes()).await?;
            return Ok(());
        }
    };
    journal::log(name, &format!("host-vm: {}", shell_words(&argv)));

    let seccomp = seccomp_filter()?;
    let mut cmd = sandbox_command(&cwd, &argv, &env, sandbox, seccomp.as_raw_fd());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Without the environment, which is long and comes from the guest.
    let mut line = command_line(&cmd);
    while let Some(i) = line.iter().position(|a| a == "--setenv") {
        line.drain(i..i + 3);
    }
    let info = format!("sandbox: {}", shell_words(&line));
    let seccomp_fd = seccomp.as_raw_fd();
    let (user_ns, net_ns) = (network.user_ns.as_raw_fd(), network.net_ns.as_raw_fd());
    // SAFETY: only async-signal-safe calls.
    unsafe {
        cmd.pre_exec(move || {
            // Into the private network. The user namespace first: it owns
            // the network namespace, and in it, the user may join that.
            if libc::setns(user_ns, libc::CLONE_NEWUSER) != 0
                || libc::setns(net_ns, libc::CLONE_NEWNET) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            // After setns, which changes the credentials.
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // bwrap reads the filter from this fd, so it must survive exec.
            if libc::fcntl(seccomp_fd, libc::F_SETFD, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            send(&mut tx, ERROR, format!("cannot run bwrap: {e}").as_bytes()).await?;
            return Ok(());
        }
    };
    drop(seccomp);
    send(&mut tx, INFO, info.as_bytes()).await?;
    let pid = child.id().unwrap_or_default();
    send(&mut tx, INFO, format!("host PID: {pid}").as_bytes()).await?;

    let mut stdout = child.stdout.take().context("no stdout")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let (mut out_buf, mut err_buf) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    let (mut out_open, mut err_open) = (true, true);
    let mut probe = [0u8; 1];
    loop {
        tokio::select! {
            n = stdout.read(&mut out_buf), if out_open => match n? {
                0 => out_open = false,
                n => send(&mut tx, OUTPUT, &out_buf[..n]).await?,
            },
            n = stderr.read(&mut err_buf), if err_open => match n? {
                0 => err_open = false,
                n => send(&mut tx, OUTPUT, &err_buf[..n]).await?,
            },
            // The guest's command ended: `kill_on_drop` stops the sandbox.
            _ = rx.read(&mut probe) => return Ok(()),
            status = child.wait(), if !out_open && !err_open => {
                let status = status?;
                let code = status.code().unwrap_or(128 + status.signal().unwrap_or(0));
                send(&mut tx, EXIT, &code.to_be_bytes()).await?;
                return Ok(());
            }
        }
    }
}

/// Whether `path` exists in the sandbox at the same path.
fn visible(path: &Path, shares: &[Share]) -> bool {
    path.is_absolute()
        && (path.starts_with("/nix/store") || shares.iter().any(|s| path.starts_with(&s.guest)))
}

/// The bubblewrap command for one program. Each share appears at its guest
/// path, as in the guest.
fn sandbox_command(
    cwd: &Path,
    argv: &[OsString],
    env: &[OsString],
    sandbox: &Sandbox,
    seccomp: i32,
) -> Command {
    // In the private network, the user is root. The program runs as the
    // user again.
    // SAFETY: plain syscalls without arguments.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let mut cmd = Command::new("bwrap");
    // `--clearenv` below: the program only gets the guest's environment.
    cmd.args(["--unshare-all", "--share-net", "--unshare-user"])
        .args(["--uid", &uid.to_string(), "--gid", &gid.to_string()])
        .args(["--disable-userns", "--die-with-parent", "--new-session"])
        .args(["--ro-bind", "/nix/store", "/nix/store"])
        .args(["--dev", "/dev", "--dev-bind-try", "/dev/kvm", "/dev/kvm"])
        .args(["--dev-bind", "/dev/net/tun", "/dev/net/tun"])
        .args(["--proc", "/proc", "--tmpfs", "/tmp"]);
    // `shares` lists parents first, so that children are mounted on top.
    for share in &sandbox.shares {
        cmd.arg(if share.writable {
            "--bind"
        } else {
            "--ro-bind"
        })
        .arg(&share.host)
        .arg(&share.guest);
    }
    for (target, link) in &sandbox.links {
        cmd.arg("--symlink").arg(target).arg(link);
    }
    cmd.arg("--chdir").arg(cwd).arg("--clearenv");
    for var in env {
        if let Some((key, value)) = split_env(var.as_bytes()) {
            cmd.arg("--setenv")
                .arg(OsStr::from_bytes(key))
                .arg(OsStr::from_bytes(value));
        }
    }
    cmd.arg("--seccomp")
        .arg(seccomp.to_string())
        .arg("--")
        .args(argv);
    cmd
}

/// Splits `KEY=VALUE` at the first `=`.
fn split_env(var: &[u8]) -> Option<(&[u8], &[u8])> {
    let i = var.iter().position(|&b| b == b'=')?;
    Some((&var[..i], &var[i + 1..]))
}

/// Syscalls that kernel exploits often use, and VMMs don't need: Cloud
/// Hypervisor and QEMU fall back to other IO without io_uring.
#[cfg(target_arch = "x86_64")]
const DENIED_SYSCALLS: &[libc::c_long] = &[
    libc::SYS_add_key,
    libc::SYS_bpf,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_io_uring_setup,
    libc::SYS_keyctl,
    libc::SYS_perf_event_open,
    libc::SYS_request_key,
];
/// `AUDIT_ARCH_X86_64` from `<linux/audit.h>`.
#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
/// Syscall numbers of the x32 ABI have this bit. Refused as a whole, as the
/// filter only knows the x86_64 numbers.
#[cfg(target_arch = "x86_64")]
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

/// A seccomp filter for bwrap's `--seccomp`: refuses `DENIED_SYSCALLS`
/// with `EPERM`, and all syscalls of other architectures. In a memfd, as
/// bwrap reads it from an fd.
#[cfg(target_arch = "x86_64")]
fn seccomp_filter() -> Result<OwnedFd> {
    // <linux/bpf_common.h> and <linux/seccomp.h>.
    const LD_W_ABS: u16 = 0x20;
    const JEQ_K: u16 = 0x15;
    const JGE_K: u16 = 0x35;
    const RET_K: u16 = 0x06;
    const RET_ALLOW: u32 = 0x7fff_0000;
    const RET_ERRNO: u32 = 0x0005_0000;
    // Offsets in `struct seccomp_data`.
    const NR: u32 = 0;
    const ARCH: u32 = 4;
    let insn = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };

    // The instruction index of the final "refuse".
    let deny = 4 + DENIED_SYSCALLS.len() + 1;
    let to_deny = |i: usize| u8::try_from(deny - i - 1).expect("the filter should be short");
    let mut prog = vec![
        insn(LD_W_ABS, 0, 0, ARCH),
        insn(JEQ_K, 0, to_deny(1), AUDIT_ARCH),
        insn(LD_W_ABS, 0, 0, NR),
        insn(JGE_K, to_deny(3), 0, X32_SYSCALL_BIT),
    ];
    for (i, &nr) in DENIED_SYSCALLS.iter().enumerate() {
        prog.push(insn(JEQ_K, to_deny(4 + i), 0, nr as u32));
    }
    prog.push(insn(RET_K, 0, 0, RET_ALLOW));
    prog.push(insn(RET_K, 0, 0, RET_ERRNO | libc::EPERM as u32));
    debug_assert_eq!(prog.len(), deny + 1);

    let bytes: Vec<u8> = prog
        .iter()
        .flat_map(|i| {
            let mut b = Vec::with_capacity(8);
            b.extend_from_slice(&i.code.to_ne_bytes());
            b.extend_from_slice(&[i.jt, i.jf]);
            b.extend_from_slice(&i.k.to_ne_bytes());
            b
        })
        .collect();
    // SAFETY: plain syscall, the name is NUL-terminated.
    let fd = unsafe { libc::memfd_create(c"agent-vm-seccomp".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("memfd_create");
    }
    // SAFETY: we own the new fd.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(&bytes)?;
    file.rewind()?;
    Ok(file.into())
}

#[cfg(not(target_arch = "x86_64"))]
fn seccomp_filter() -> Result<OwnedFd> {
    bail!("host-vm only supports x86_64 hosts")
}

/// Reads a list of strings, see the module docs.
async fn read_list(rx: &mut (impl AsyncRead + Unpin), budget: &mut usize) -> Result<Vec<OsString>> {
    let n = rx.read_u32().await?;
    if n > MAX_STRINGS {
        bail!("too many strings: {n}");
    }
    let mut list = Vec::new();
    for _ in 0..n {
        let len = rx.read_u32().await? as usize;
        *budget = budget.checked_sub(len).context("request too large")?;
        let mut s = vec![0; len];
        rx.read_exact(&mut s).await?;
        list.push(OsString::from_vec(s));
    }
    Ok(list)
}

async fn send(tx: &mut (impl AsyncWriteExt + Unpin), kind: u8, data: &[u8]) -> Result<()> {
    tx.write_u8(kind).await?;
    tx.write_u32(data.len().try_into()?).await?;
    tx.write_all(data).await?;
    Ok(())
}

/// The program and arguments of `cmd`.
fn command_line(cmd: &Command) -> Vec<OsString> {
    let cmd = cmd.as_std();
    std::iter::once(cmd.get_program().to_owned())
        .chain(cmd.get_args().map(OsStr::to_owned))
        .collect()
}

/// Joins arguments for logs, quoting those with spaces.
fn shell_words(args: &[OsString]) -> String {
    args.iter()
        .map(|a| {
            let a = a.to_string_lossy();
            if a.contains(char::is_whitespace) || a.is_empty() {
                format!("'{a}'")
            } else {
                a.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `host-vm`: runs a program on the host instead of nested in this VM, e.g.
/// Cloud Hypervisor or QEMU. Its output goes to a log file.
///
/// The host only has /nix/store and the shared directories, e.g.
/// /tmp/agent-vm. The program, its files, and the working directory must be
/// there. The program has /dev/kvm and a private network with tap0-tap3
/// (192.0.2.1/26, .65/26, .129/26, and .193/26 on the host side), shared by
/// all host-vm programs of this VM. It has no other network.
#[derive(Debug, Parser)]
#[command(name = "host-vm")]
struct ClientCli {
    /// Print the log file, the sandbox command, and the host PID.
    #[arg(short, long)]
    verbose: bool,
    /// Write the output to PATH instead of
    /// /tmp/agent-vm/host-vms/<hostname>/<n>-<program>.log. `-` is stdout.
    #[arg(long, value_name = "PATH")]
    log: Option<PathBuf>,
    /// The program and its arguments.
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<OsString>,
}

/// The guest side: `agent-vm __host-vm`, run as `host-vm` in the guest.
pub fn client_main(args: &[OsString]) -> Result<ExitCode> {
    let cli = ClientCli::parse_from(
        std::iter::once(OsString::from("host-vm")).chain(args.iter().cloned()),
    );
    let program = resolve(Path::new(&cli.command[0]))?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let mut argv = cli.command.clone();
    argv[0] = program.clone().into_os_string();

    let (mut log, log_path): (Box<dyn Write>, _) = match &cli.log {
        Some(p) if p == Path::new("-") => (Box::new(std::io::stdout()), None),
        Some(p) => (Box::new(File::create(p)?), Some(p.clone())),
        None => {
            let (file, path) = new_log(&program)?;
            (Box::new(file), Some(path))
        }
    };
    if let (true, Some(path)) = (cli.verbose, &log_path) {
        eprintln!("host-vm: log: {}", path.display());
    }

    let mut stream = connect_host(ports::HOST_VM)?;
    let env: Vec<OsString> = std::env::vars_os()
        .map(|(k, v)| {
            let mut kv = k;
            kv.push("=");
            kv.push(v);
            kv
        })
        .collect();
    let mut request = Vec::new();
    for list in [&[cwd.into_os_string()][..], &argv, &env] {
        request.extend_from_slice(&u32::try_from(list.len())?.to_be_bytes());
        for s in list {
            request.extend_from_slice(&u32::try_from(s.len())?.to_be_bytes());
            request.extend_from_slice(s.as_bytes());
        }
    }
    stream.write_all(&request)?;

    loop {
        let mut header = [0u8; 5];
        if stream.read_exact(&mut header).is_err() {
            bail!("the host closed the connection");
        }
        let len = u32::from_be_bytes(header[1..].try_into()?) as usize;
        let mut data = vec![0; len];
        stream.read_exact(&mut data)?;
        match header[0] {
            OUTPUT => {
                log.write_all(&data)?;
                log.flush()?;
            }
            INFO if cli.verbose => eprintln!("host-vm: {}", String::from_utf8_lossy(&data)),
            INFO => {}
            EXIT => {
                let code = i32::from_be_bytes(data.as_slice().try_into()?);
                return Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)));
            }
            ERROR => bail!("{}", String::from_utf8_lossy(&data)),
            kind => bail!("unknown frame {kind}"),
        }
    }
}

/// Resolves `program` like a shell, and then symlinks until it lies in
/// `/nix/store` or no symlink is left: the host doesn't have the guest's
/// `/run/current-system`, but the store paths behind it. Links inside the
/// store stay, as multi-call binaries like coreutils need their name.
fn resolve(program: &Path) -> Result<PathBuf> {
    let found = if program.components().count() > 1 {
        Some(std::path::absolute(program)?)
    } else {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(program))
                .find(|p| p.is_file())
        })
    };
    let mut path = found.with_context(|| format!("{} not found", program.display()))?;
    // Like the kernel's limit, see path_resolution(7).
    for _ in 0..40 {
        if path.starts_with("/nix/store") {
            return Ok(path);
        }
        let parent = path.parent().context("invalid path")?.canonicalize()?;
        let path_in_parent = parent.join(path.file_name().context("invalid path")?);
        match fs::read_link(&path_in_parent) {
            Ok(target) => path = parent.join(target),
            Err(_) => return Ok(path_in_parent),
        }
    }
    bail!("too many symlinks: {}", program.display())
}

/// Creates the next free log file in `LOG_DIR/<hostname>/`.
fn new_log(program: &Path) -> Result<(File, PathBuf)> {
    let hostname = fs::read_to_string("/proc/sys/kernel/hostname")?;
    let dir = Path::new(LOG_DIR).join(hostname.trim());
    fs::create_dir_all(&dir)?;
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    for n in 1.. {
        let path = dir.join(format!("{n}-{name}.log"));
        match File::create_new(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("cannot create {}", path.display())),
        }
    }
    unreachable!()
}

/// Connects to `port` on the host via vsock.
fn connect_host(port: u32) -> Result<StdUnixStream> {
    // SAFETY: plain syscalls on our own fd and a zeroed sockaddr.
    unsafe {
        let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("vsock socket");
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let mut addr: libc::sockaddr_vm = std::mem::zeroed();
        addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
        addr.svm_cid = libc::VMADDR_CID_HOST;
        addr.svm_port = port;
        let len = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        if libc::connect(fd.as_raw_fd(), (&raw const addr).cast(), len) != 0 {
            return Err(std::io::Error::last_os_error()).context("cannot reach the host");
        }
        // A plain stream socket: `UnixStream` only adds read and write.
        Ok(StdUnixStream::from(fd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(host: &str, guest: &str) -> Share {
        Share {
            host: host.into(),
            guest: guest.into(),
            writable: true,
            rarely_changes: false,
        }
    }

    #[test]
    fn only_store_and_shares_are_visible() {
        let shares = [
            share("/s/home", "/home/u"),
            share("/tmp/agent-vm", "/tmp/agent-vm"),
        ];
        assert!(visible(Path::new("/nix/store/x-ch/bin/ch"), &shares));
        assert!(visible(
            Path::new("/home/u/dev/ch/target/debug/ch"),
            &shares
        ));
        assert!(visible(Path::new("/tmp/agent-vm/img"), &shares));
        assert!(!visible(Path::new("/tmp/img"), &shares));
        assert!(!visible(
            Path::new("/run/current-system/sw/bin/ch"),
            &shares
        ));
        assert!(!visible(Path::new("relative/ch"), &shares));
    }

    #[test]
    fn shares_appear_at_their_guest_paths() {
        let shares = [share("/s/home", "/home/u")];
        let sandbox = Sandbox {
            shares: shares.to_vec(),
            links: vec![("/nix/store/x-system".into(), "/run/current-system".into())],
        };
        let cmd = sandbox_command(
            Path::new("/home/u"),
            &["/nix/store/x/bin/ch".into()],
            &["A=b=c".into()],
            &sandbox,
            3,
        );
        let line = shell_words(&command_line(&cmd));
        assert!(line.contains("--bind /s/home /home/u"), "{line}");
        assert!(line.contains("--setenv A b=c"), "{line}");
        assert!(
            line.contains("--symlink /nix/store/x-system /run/current-system"),
            "{line}"
        );
        assert!(
            line.ends_with("--seccomp 3 -- /nix/store/x/bin/ch"),
            "{line}"
        );
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn seccomp_filter_has_valid_jumps() {
        let fd = seccomp_filter().expect("a memfd should be available");
        let mut bytes = Vec::new();
        File::from(fd)
            .read_to_end(&mut bytes)
            .expect("the memfd should be readable");
        let insns: Vec<_> = bytes.chunks(8).collect();
        assert_eq!(insns.len(), 4 + DENIED_SYSCALLS.len() + 2);
        // Every jump lands inside the program, and it ends with returns.
        for (i, insn) in insns.iter().enumerate() {
            let (jt, jf) = (insn[2] as usize, insn[3] as usize);
            assert!(i + jt + 1 < insns.len() && i + jf + 1 < insns.len() || insn[0] == 0x06);
        }
        assert!(insns[insns.len() - 2..].iter().all(|insn| insn[0] == 0x06));
    }
}
