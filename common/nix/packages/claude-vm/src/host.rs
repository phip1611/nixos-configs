//! The `claude-vm` command.

use crate::session::{self, User};
use crate::vm::{Filesystem, Plan, Vm};
use anyhow::{Context, Result};
use clap::Parser;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tokio::signal::unix::{SignalKind, signal};

/// Unix socket paths are limited to 108 bytes, so names must be short.
const MAX_NAME: usize = 24;

/// Boots an isolated microVM with its console in the terminal.
///
/// Log in as root, without a password. `poweroff` stops the VM.
#[derive(Debug, Parser)]
#[command(name = "claude-vm")]
struct Cli {}

/// Parses the command line and runs the VM.
pub fn main() -> Result<ExitCode> {
    Cli::parse();
    let cwd = std::env::current_dir()?.canonicalize()?;
    let name = format!("{}-{}", project_name(&cwd), std::process::id());
    // Single-threaded: PR_SET_PDEATHSIG in children refers to the thread
    // that spawned them, which must live as long as this process.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(run(name))
}

/// Prepares the run dir, runs the VM, and cleans up in any case, also when a
/// signal arrives.
async fn run(name: String) -> Result<ExitCode> {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let run_dir = Path::new(&runtime_dir).join("claude-vm").join(&name);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&run_dir)?;
    // Closing the terminal or SIGTERM stop the VM: dropping `run_vm()` kills
    // all its processes, and the cleanup below runs in any case. Cloud
    // Hypervisor puts the terminal into raw mode, so Ctrl-C goes to the VM.
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sighup = signal(SignalKind::hangup())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let result = tokio::select! {
        result = run_vm(&run_dir) => result,
        _ = sigint.recv() => Ok(signal_exit(libc::SIGINT)),
        _ = sighup.recv() => Ok(signal_exit(libc::SIGHUP)),
        _ = sigterm.recv() => Ok(signal_exit(libc::SIGTERM)),
    };
    let _ = fs::remove_dir_all(&run_dir);
    result
}

/// Writes the guest's config and runs the VM until it stops.
async fn run_vm(run_dir: &Path) -> Result<ExitCode> {
    let config_dir = run_dir.join("config");
    session::write(&config_dir, &current_user()?, &run_dir.join("ssh_key"))?;
    let guest =
        PathBuf::from(std::env::var_os("CLAUDE_VM_GUEST").context("CLAUDE_VM_GUEST is not set")?);
    let kernel_params = fs::read_to_string(guest.join("kernel-params"))?;
    let filesystems = vec![
        Filesystem {
            tag: "nix-store".into(),
            dir: "/nix/store".into(),
            socket: run_dir.join("fs-nix-store.sock"),
            readonly: true,
        },
        Filesystem {
            tag: "config".into(),
            dir: config_dir.clone(),
            socket: run_dir.join("fs-config.sock"),
            readonly: true,
        },
    ];
    // SAFETY: plain syscalls.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let plan = Plan {
        vsock: run_dir.join("vsock.sock"),
        log_dir: run_dir.to_owned(),
        filesystems,
        kernel: guest.join("kernel"),
        initrd: guest.join("initrd"),
        cmdline: format!("{} init={}/init", kernel_params.trim(), guest.display()),
        vcpus: host_cpus(),
        memory_mib: host_memory_mib(),
        uid,
        gid,
    };
    let status = Vm::start(plan).await?.wait().await?;
    Ok(match status.code() {
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => signal_exit(status.signal().unwrap_or(0)),
    })
}

/// The shell's exit code for a process killed by `signal`.
fn signal_exit(signal: i32) -> ExitCode {
    ExitCode::from(128 + signal as u8)
}

/// The user who runs claude-vm. The guest gets the same user.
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

/// The name of a directory, usable in file names.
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
    const ALIGN_MIB: u64 = 128;
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kib: u64 = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(4 * 1024 * 1024);
    (kib / 1024) / ALIGN_MIB * ALIGN_MIB
}
