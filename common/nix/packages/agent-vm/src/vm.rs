//! Runs the VM: one virtiofsd per share and Cloud Hypervisor.

use anyhow::{Context, Result, bail};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;
use tokio::process::{Child, Command};

/// The ID that unmapped users and groups get in a user namespace, see
/// `/proc/sys/kernel/overflowuid`.
const OVERFLOW_ID: u32 = 65534;

/// Everything needed to start one VM.
pub struct Plan {
    /// Cloud Hypervisor's hybrid vsock socket, see `vsock.rs`.
    pub vsock: PathBuf,
    /// Where the logs of Cloud Hypervisor and the helpers go.
    pub log_dir: PathBuf,
    /// One virtiofsd each.
    pub filesystems: Vec<Filesystem>,
    /// The guest's kernel, initrd, and kernel command line.
    pub kernel: PathBuf,
    pub initrd: PathBuf,
    pub cmdline: String,
    /// The VM's size.
    pub vcpus: u32,
    pub memory_mib: u64,
    /// The host user, for virtiofsd's ID mapping.
    pub uid: u32,
    pub gid: u32,
}

/// One virtiofs share.
pub struct Filesystem {
    /// The virtiofs tag that the guest mounts.
    pub tag: String,
    /// The shared host directory.
    pub dir: PathBuf,
    /// virtiofsd's vhost-user socket.
    pub socket: PathBuf,
    /// Read-only instead of read-write.
    pub readonly: bool,
}

/// A running VM. Its processes die with this process.
pub struct Vm {
    cloud_hypervisor: Child,
    _helpers: Vec<Child>,
}

impl Vm {
    /// Starts one virtiofsd per share, and then Cloud Hypervisor.
    pub async fn start(plan: Plan) -> Result<Self> {
        let mut helpers = Vec::new();
        for fs in &plan.filesystems {
            helpers.push(spawn_virtiofsd(&plan, fs)?);
        }
        for fs in &plan.filesystems {
            wait_for_socket(&fs.socket).await?;
        }
        Ok(Self {
            cloud_hypervisor: spawn_cloud_hypervisor(&plan)?,
            _helpers: helpers,
        })
    }

    /// Waits until the VM stops, e.g. after `poweroff` in the guest.
    pub async fn wait(mut self) -> Result<ExitStatus> {
        Ok(self.cloud_hypervisor.wait().await?)
    }
}

/// Starts an unprivileged, sandboxed virtiofsd for one share.
fn spawn_virtiofsd(plan: &Plan, fs: &Filesystem) -> Result<Child> {
    let mut cmd = Command::new("virtiofsd");
    cmd.arg("--shared-dir")
        .arg(&fs.dir)
        .arg("--socket-path")
        .arg(&fs.socket)
        // Unprivileged: only the user's own UID and GID exist in the
        // sandbox. virtiofsd sees all other owners as nobody (overflow ID).
        // Show them as root in the guest instead: almost all foreign files
        // belong to root, e.g. everything in /nix/store, and tools like ssh
        // reject config files owned by nobody.
        .args(["--sandbox", "namespace"])
        .arg(format!("--uid-map=:{0}:{0}:1:", plan.uid))
        .arg(format!("--gid-map=:{0}:{0}:1:", plan.gid))
        .arg(format!("--translate-uid=host:{OVERFLOW_ID}:0:1"))
        .arg(format!("--translate-gid=host:{OVERFLOW_ID}:0:1"))
        .args(["--cache", "auto", "--log-level", "error"]);
    if fs.readonly {
        cmd.arg("--readonly");
    }
    let log = File::create(plan.log_dir.join(format!("virtiofsd-{}.log", fs.tag)))?;
    cmd.stdout(log.try_clone()?).stderr(log);
    spawn(cmd)
}

/// Starts Cloud Hypervisor: direct kernel boot, with the guest's console in
/// the terminal.
fn spawn_cloud_hypervisor(plan: &Plan) -> Result<Child> {
    let mut cmd = Command::new("cloud-hypervisor");
    cmd.arg("--kernel")
        .arg(&plan.kernel)
        .arg("--initramfs")
        .arg(&plan.initrd)
        .args(["--cmdline", &plan.cmdline])
        .args(["--cpus", &format!("boot={}", plan.vcpus)])
        // Shared memory is required by virtiofs. Pages are only allocated
        // when the guest uses them.
        .args(["--memory", &format!("size={}M,shared=on", plan.memory_mib)])
        .args(["--serial", "off", "--console", "tty"])
        .arg("--vsock")
        .arg(format!("cid=3,socket={}", plan.vsock.display()))
        .arg("--fs");
    for fs in &plan.filesystems {
        cmd.arg(format!("tag={},socket={}", fs.tag, fs.socket.display()));
    }
    spawn(cmd)
}

/// Spawns a child that dies with this process.
fn spawn(mut cmd: Command) -> Result<Child> {
    cmd.kill_on_drop(true);
    // SAFETY: prctl() is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let program = cmd.as_std().get_program().to_owned();
    cmd.spawn()
        .with_context(|| format!("cannot start {}", program.to_string_lossy()))
}

/// Waits until a helper created its socket.
async fn wait_for_socket(path: &Path) -> Result<()> {
    for _ in 0..2500 {
        if path.exists() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    bail!("timeout waiting for {}", path.display())
}
