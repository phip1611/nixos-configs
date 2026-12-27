//! Runs the VM with Cloud Hypervisor, a virtiofsd for each share, passt for the
//! network, and the host services for the guest (ssh-agent, nix-daemon).

use crate::{agent, clipboard, journal, ports, vsock};
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::process::{Child, Command};
use tokio::time::sleep;

/// The lowest priority, for this process and its children. Nice values range
/// from -20 (highest) to 19 (lowest), see setpriority(2). `PRIO_MAX` is 20,
/// one past the lowest value.
const NICE: libc::c_int = libc::PRIO_MAX - 1;
/// The ID that unmapped users and groups get in a user namespace, see
/// `/proc/sys/kernel/overflowuid`. virtiofsd runs in a user namespace with
/// only the user's IDs, so it sees files of all other owners, e.g. root in
/// /nix/store, with this ID. `spawn_virtiofsd` shows them as root instead.
const OVERFLOW_ID: u32 = 65534;
/// Prefer VMs when the host runs out of memory. The value ranges from -1000
/// (never kill) to 1000 (kill first), and children inherit it. See
/// `oom_score_adj` in https://docs.kernel.org/filesystems/proc.html.
const OOM_SCORE_ADJ: &str = "1000";
/// The guest's vsock address (context ID). 0 to 2 are reserved for the
/// hypervisor, local, and the host, see vsock(7), so 3 is the first that a
/// guest may use. With Cloud Hypervisor's hybrid vsock, the host side is a
/// Unix socket for each VM, so all VMs can use the same ID.
const GUEST_CID: u32 = 3;
/// The guest finds the scratch disk as `/dev/disk/by-id/virtio-scratch`,
/// see `guest.nix`.
const SCRATCH_DISK_SERIAL: &str = "scratch";

/// Cloud Hypervisor's output, in the log dir.
pub(crate) const CH_LOG: &str = "cloud-hypervisor.log";
/// How Cloud Hypervisor's SIGSYS handler starts its line in `CH_LOG` for a
/// system call that its seccomp filter forbids, e.g. `Probable seccomp
/// violation: si_syscall=41 si_arch=0xc000003e thread=vcpu0`.
pub(crate) const SECCOMP_VIOLATION: &str = "Probable seccomp violation:";
/// The guest's console, in the log dir, with `--debug`.
pub(crate) const CONSOLE_LOG: &str = "console.log";

/// Lowers the priority of this process and of all processes it starts, which
/// inherit it: the lowest CPU priority, and the OOM killer kills it first.
///
/// With cgroup v2, the nice value only counts within the same cgroup, e.g. the
/// terminal's. Under load, a VM still gets the same CPU share as the user's
/// other apps, like a `cargo build` in the terminal.
pub(crate) fn lower_priority() -> Result<()> {
    // SAFETY: plain syscall. On Linux, it only changes the calling thread, so
    // call it before other threads start. They inherit the value.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, NICE) } != 0 {
        return Err(io::Error::last_os_error()).context("cannot lower the CPU priority");
    }
    fs::write("/proc/self/oom_score_adj", OOM_SCORE_ADJ)?;
    Ok(())
}

/// Everything needed to start one VM.
pub(crate) struct Plan {
    /// The session name, for logs.
    pub name: String,
    /// Cloud Hypervisor's hybrid vsock socket, see `vsock.rs`.
    pub vsock: PathBuf,
    /// Where the logs of Cloud Hypervisor and the helpers go.
    pub log_dir: PathBuf,
    /// One virtiofsd each.
    pub filesystems: Vec<Filesystem>,
    /// vhost-user socket of passt.
    pub net_socket: PathBuf,
    /// The guest's kernel.
    pub kernel: PathBuf,
    /// The guest's initrd.
    pub initrd: PathBuf,
    /// The guest's kernel command line.
    pub cmdline: String,
    /// The guest's number of vCPUs.
    pub vcpus: u32,
    /// The guest's memory in MiB.
    pub memory_mib: u64,
    /// The host user's UID, for virtiofsd's ID mapping.
    pub uid: u32,
    /// The host user's GID, for virtiofsd's ID mapping.
    pub gid: u32,
    /// The host's ssh-agent. None if it has none.
    pub ssh_auth_sock: Option<PathBuf>,
    /// Allow all SSH logins and signatures, not only those for Git.
    pub allow_all_ssh: bool,
    /// The user's `known_hosts`, to log which host a login is for.
    pub known_hosts: PathBuf,
    /// The nix-daemon socket for the guest. None if it gets no Nix.
    pub nix_daemon_socket: Option<PathBuf>,
    /// Let the guest paste images from the host's clipboard.
    pub clipboard: bool,
    /// The guest's empty disk for large files that don't need to last, a
    /// deleted file. Cloud Hypervisor inherits it.
    pub scratch_disk: RawFd,
    /// Write the guest's console to `log_dir`.
    pub console_log: bool,
}

/// One virtiofs share.
pub(crate) struct Filesystem {
    /// The virtiofs tag that the guest mounts.
    pub tag: String,
    /// The shared host directory.
    pub dir: PathBuf,
    /// virtiofsd's vhost-user socket.
    pub socket: PathBuf,
    /// Read-only instead of read-write.
    pub readonly: bool,
    /// Lets the guest cache files and metadata without asking the host
    /// again. Only for directories that the host rarely changes: the guest
    /// may not see changes until the VM restarts.
    pub cache_fully: bool,
}

/// A running VM. Its processes die with the host process.
pub(crate) struct Vm {
    /// For the journal.
    name: String,
    cloud_hypervisor: Process,
    /// passt and one virtiofsd per share.
    helpers: Vec<Process>,
}

/// A process of the VM, and what the journal calls it.
struct Process {
    what: String,
    child: Child,
    log: PathBuf,
}

impl Process {
    /// Logs it if the process has exited, with the last line of its log.
    /// Each process runs as long as the VM. Returns whether it exited.
    fn log_early_exit(&mut self, vm: &str) -> bool {
        let Ok(Some(status)) = self.child.try_wait() else {
            return false;
        };
        let log = fs::read_to_string(&self.log).unwrap_or_default();
        let last = log.lines().last().unwrap_or("no output");
        let msg = format!("{} exited early ({status}): {last}", self.what);
        eprintln!("agent-vm: {msg}");
        journal::log(vm, &msg);
        true
    }
}

impl Vm {
    /// Starts the host services for the guest, one virtiofsd per share,
    /// passt, and then Cloud Hypervisor.
    pub(crate) async fn start(plan: Plan) -> Result<Self> {
        if let Some(upstream) = &plan.ssh_auth_sock {
            serve_ssh_agent(&plan, upstream.clone())?;
        }
        if plan.clipboard {
            serve_clipboard(&plan)?;
        }
        if let Some(socket) = &plan.nix_daemon_socket {
            symlink(socket, vsock::listener_path(&plan.vsock, ports::NIX_DAEMON))?;
        }

        let mut helpers = vec![spawn_passt(&plan)?];
        for fs in &plan.filesystems {
            helpers.push(spawn_virtiofsd(&plan, fs)?);
        }
        wait_for_socket(&plan.net_socket).await?;
        for fs in &plan.filesystems {
            wait_for_socket(&fs.socket).await?;
        }
        Ok(Self {
            name: plan.name.clone(),
            cloud_hypervisor: spawn_cloud_hypervisor(&plan)?,
            helpers,
        })
    }

    /// Returns the exit status if the VM stopped.
    pub(crate) fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.cloud_hypervisor.child.try_wait()?)
    }

    /// Stops the VM. virtiofsd and passt exit with it. Logs the processes
    /// that exited before, e.g. because they crashed.
    pub(crate) async fn stop(mut self) {
        // The helpers also exit when Cloud Hypervisor does.
        if !self.cloud_hypervisor.log_early_exit(&self.name) {
            for process in &mut self.helpers {
                process.log_early_exit(&self.name);
            }
        }
        let _ = self.cloud_hypervisor.child.kill().await;
    }
}

/// Serves the guest's ssh-agent connections. Errors go to the journal.
fn serve_ssh_agent(plan: &Plan, upstream: PathBuf) -> Result<()> {
    let listener = UnixListener::bind(vsock::listener_path(&plan.vsock, ports::SSH_AGENT))?;
    let (name, known_hosts) = (plan.name.clone(), Arc::new(plan.known_hosts.clone()));
    let allow_all = plan.allow_all_ssh;
    let upstream = Arc::new(upstream);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (name, upstream, known_hosts) = (
                name.clone(),
                Arc::clone(&upstream),
                Arc::clone(&known_hosts),
            );
            tokio::spawn(async move {
                if let Err(e) =
                    agent::handle(name.clone(), stream, &upstream, &known_hosts, allow_all).await
                {
                    journal::log(&name, &format!("ssh-agent: {e:#}"));
                }
            });
        }
    });
    Ok(())
}

/// Serves the guest's clipboard requests. Errors go to the journal.
fn serve_clipboard(plan: &Plan) -> Result<()> {
    let listener = UnixListener::bind(vsock::listener_path(&plan.vsock, ports::CLIPBOARD))?;
    let name = plan.name.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let name = name.clone();
            tokio::spawn(async move {
                if let Err(e) = clipboard::handle(&name, stream).await {
                    journal::log(&name, &format!("clipboard: {e:#}"));
                }
            });
        }
    });
    Ok(())
}

/// The guest's DNS server. passt forwards it to the host's resolver, which
/// also knows tailnet names (MagicDNS). Link-local, so it can't collide with
/// a real network.
const GUEST_DNS: &str = "169.254.1.53";
/// The host's resolver: systemd-resolved, see resolved.conf(5).
const HOST_DNS: &str = "127.0.0.53";

/// The VM's network: like the host's, but without access to the host's
/// loopback services (`--no-map-gw`), except for DNS.
fn spawn_passt(plan: &Plan) -> Result<Process> {
    let mut cmd = Command::new("passt");
    cmd.args(["--vhost-user", "--foreground", "--quiet", "--one-off"])
        .arg("--no-map-gw")
        .args([
            "--dns",
            GUEST_DNS,
            "--dns-forward",
            GUEST_DNS,
            "--dns-host",
            HOST_DNS,
        ])
        .arg("--socket")
        .arg(&plan.net_socket);
    spawn(cmd, "passt", &plan.log_dir.join("passt.log"))
}

/// Starts an unprivileged, sandboxed virtiofsd for one share.
///
/// virtiofsd runs as the user, in its own user namespace
/// (`--sandbox namespace`). In it, only the user's UID and GID exist, mapped to
/// themselves, so the guest sees the user's files with the user's IDs.
///
/// virtiofsd sees files of all other owners as the overflow ID (nobody). It
/// shows them as root in the guest instead (`--translate-uid`,
/// `--translate-gid`): almost all of them belong to root, e.g. everything in
/// /nix/store, and tools like ssh reject config files owned by nobody.
fn spawn_virtiofsd(plan: &Plan, fs: &Filesystem) -> Result<Process> {
    let mut cmd = Command::new("virtiofsd");
    cmd.arg("--shared-dir")
        .arg(&fs.dir)
        .arg("--socket-path")
        .arg(&fs.socket)
        .arg("--sandbox")
        .arg("namespace")
        .arg(format!("--uid-map=:{0}:{0}:1:", plan.uid))
        .arg(format!("--gid-map=:{0}:{0}:1:", plan.gid))
        .arg(format!("--translate-uid=host:{OVERFLOW_ID}:0:1"))
        .arg(format!("--translate-gid=host:{OVERFLOW_ID}:0:1"))
        .arg("--log-level")
        .arg("error");
    // A Rust build looks up the toolchain's files thousands of times. With
    // full caching, these lookups stay in the guest: measured 15-20 % faster.
    // Otherwise, the guest revalidates after a second, so that it sees the
    // user's edits on the host.
    cmd.arg("--cache")
        .arg(if fs.cache_fully { "always" } else { "auto" });
    if fs.readonly {
        cmd.arg("--readonly");
    }
    let log = plan.log_dir.join(format!("virtiofsd-{}.log", fs.tag));
    spawn(cmd, &format!("virtiofsd of {}", fs.dir.display()), &log)
}

/// Starts Cloud Hypervisor: direct kernel boot, with all devices.
fn spawn_cloud_hypervisor(plan: &Plan) -> Result<Process> {
    let mut cmd = Command::new("cloud-hypervisor");
    // Restricts Cloud Hypervisor to the paths in its configuration, and to
    // the system calls that each of its threads needs. A forbidden system
    // call stops it, and it logs the call, see `SECCOMP_VIOLATION`.
    cmd.arg("--landlock")
        .arg("--seccomp")
        .arg("true")
        .arg("--kernel")
        .arg(&plan.kernel)
        .arg("--initramfs")
        .arg(&plan.initrd)
        .arg("--cmdline")
        .arg(&plan.cmdline)
        // Nested virtualization: /dev/kvm in the guest.
        .arg("--cpus")
        .arg(format!("boot={},nested=on", plan.vcpus))
        // Shared memory is required by virtiofs. Pages are only allocated
        // when the guest uses them. Transparent huge pages also need
        // `shmem_enabled` set to `advise` on the host, see the NixOS module.
        .arg("--memory")
        .arg(format!("size={}M,shared=on,thp=on", plan.memory_mib))
        // Free page reporting gives memory that the guest freed back to the
        // host.
        .arg("--balloon")
        .arg("size=0,free_page_reporting=on")
        .arg("--serial")
        .arg("off")
        .arg("--console")
        .arg(match plan.console_log {
            true => format!("file={}", plan.log_dir.join(CONSOLE_LOG).display()),
            false => "off".into(),
        })
        .arg("--net")
        .arg(format!(
            "vhost_user=true,socket={},vhost_mode=client",
            plan.net_socket.display()
        ))
        .arg("--vsock")
        .arg(format!("cid={GUEST_CID},socket={}", plan.vsock.display()))
        // Via its own `/proc` entry: Landlock doesn't let it access the
        // entries of other processes, e.g. agent-vm's.
        .arg("--disk")
        .arg(format!(
            "path=/proc/self/fd/{},serial={SCRATCH_DISK_SERIAL},image_type=raw",
            plan.scratch_disk
        ))
        .arg("--fs");
    for fs in &plan.filesystems {
        cmd.arg(format!("tag={},socket={}", fs.tag, fs.socket.display()));
    }
    // Copied out: the closure must not borrow `plan`.
    let scratch_disk = plan.scratch_disk;
    // SAFETY: fcntl() is async-signal-safe.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(scratch_disk, libc::F_SETFD, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    spawn(cmd, "Cloud Hypervisor", &plan.log_dir.join(CH_LOG))
}

/// Spawns a child that dies with this process. Its output goes to `log`.
fn spawn(mut cmd: Command, what: &str, log: &Path) -> Result<Process> {
    let file = File::create(log)?;
    cmd.stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .kill_on_drop(true);
    // SAFETY: prctl() is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let program = cmd.as_std().get_program().to_owned();
    let child = cmd
        .spawn()
        .with_context(|| format!("cannot start {}", program.to_string_lossy()))?;
    Ok(Process {
        what: what.to_owned(),
        child,
        log: log.to_owned(),
    })
}

/// Waits until a helper created its socket.
async fn wait_for_socket(path: &Path) -> Result<()> {
    for _ in 0..2500 {
        if path.exists() {
            return Ok(());
        }
        sleep(Duration::from_millis(2)).await;
    }
    bail!("timeout waiting for {}", path.display())
}
