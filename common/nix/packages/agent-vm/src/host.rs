//! The `agent-vm` command.

use crate::session::{self, User};
use crate::vm::{self, Filesystem, Plan, Vm};
use anyhow::{Context, Result};
use clap::Parser;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tokio::signal::unix::{SignalKind, signal};

/// Maximum length of the project part of a VM's name. The VM's sockets are
/// in `$XDG_RUNTIME_DIR/agent-vm/<project>-<pid>/`, and Unix socket paths
/// have at most 107 bytes. With 24 and `/run/user/<uid>`, the longest path
/// has at most 80 bytes.
const MAX_NAME: usize = 24;

/// Boots an isolated microVM with its console in the terminal.
///
/// Log in as root, without a password. `poweroff` stops the VM.
#[derive(Debug, Parser)]
#[command(name = "agent-vm")]
struct Cli {}

/// Parses the command line, moves into the VM's scope, and runs the VM.
pub fn main() -> Result<ExitCode> {
    Cli::parse();
    let cwd = std::env::current_dir()?.canonicalize()?;
    // The PID stays the same in the scope: `systemd-run --scope` execs.
    let name = format!("{}-{}", project_name(&cwd), std::process::id());
    vm::enter_scope(&name)?;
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
    let run_dir = Path::new(&runtime_dir).join("agent-vm").join(&name);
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
        PathBuf::from(std::env::var_os("AGENT_VM_GUEST").context("AGENT_VM_GUEST is not set")?);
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
///
/// Shells report a process that a signal killed with the exit code 128 plus the
/// signal number, e.g. 130 after Ctrl+C (SIGINT). agent-vm does the same when
/// it or the process it waits for stops because of a signal, so that callers
/// can tell an interruption from an error.
fn signal_exit(signal: i32) -> ExitCode {
    ExitCode::from(128 + signal as u8)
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

/// The name of a directory, usable in file and unit names.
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
}
