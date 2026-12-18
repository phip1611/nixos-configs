//! Runs the VM with Cloud Hypervisor, a virtiofsd for each share, passt for the
//! network, and the host services for the guest (ssh-agent, nix-daemon, port
//! forwards).

use crate::forward::{self, Forward};
use crate::host_vm::{self, Sandbox};
use crate::{agent, journal, ports, vsock};
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::process::{Child, Command};

/// The lowest priority, for this process and its children.
const NICE: libc::c_int = 19;
/// The ID that unmapped users and groups get in a user namespace, see
/// `/proc/sys/kernel/overflowuid`. virtiofsd runs in a user namespace with
/// only the user's IDs, so it sees files of all other owners, e.g. root in
/// /nix/store, with this ID. `spawn_virtiofsd` shows them as root instead.
const OVERFLOW_ID: u32 = 65534;
/// Prefer VMs when the host runs out of memory. The value ranges from -1000
/// (never kill) to 1000 (kill first), and children inherit it. See
/// `oom_score_adj` in https://docs.kernel.org/filesystems/proc.html.
const OOM_SCORE_ADJ: &str = "1000";
/// Set in the environment once this process runs in its scope.
const SCOPE_ENV: &str = "AGENT_VM_SCOPE";

/// Moves this process into its own systemd scope with idle CPU and IO
/// priority, by running itself again via `systemd-run`. With
/// cgroup v2, `nice` alone only counts within the same cgroup. Returns only
/// within the scope.
pub fn enter_scope(name: &str) -> Result<()> {
    if std::env::var_os(SCOPE_ENV).is_some() {
        fs::write("/proc/self/oom_score_adj", OOM_SCORE_ADJ)?;
        return Ok(());
    }
    let err = std::process::Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect"])
        // Otherwise, systemd-run expands `$VAR` in our arguments, e.g. in a
        // prompt for the agent.
        .arg("--expand-environment=no")
        .arg(format!("--unit=agent-vm-{name}"))
        .arg(format!("--nice={NICE}"))
        .args(["-p", "CPUWeight=idle", "-p", "IOWeight=1", "--"])
        .arg(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env(SCOPE_ENV, "1")
        .exec();
    Err(err).context("cannot run systemd-run")
}

/// Everything needed to start one VM.
pub struct Plan {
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
    /// Allow SSH logins and all signatures, not only Git signatures.
    pub allow_ssh: bool,
    /// The user's `known_hosts`, to log which host a login is for.
    pub known_hosts: PathBuf,
    /// The nix-daemon proxy of the NixOS module. None if it has none.
    pub nix_daemon_socket: Option<PathBuf>,
    /// Host services reachable in the guest (`--port`).
    pub forward_into_guest: Vec<Forward>,
    /// Guest services reachable on the host (`--publish`).
    pub forward_out_of_guest: Vec<Forward>,
    /// What the sandbox of `host-vm` sees, see `host_vm.rs`.
    pub sandbox: Sandbox,
    /// Write the guest's console to `log_dir`.
    pub console_log: bool,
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
    /// Lets the guest cache files and metadata without asking the host
    /// again. Only for directories that the host rarely changes: the guest
    /// may not see changes until the VM restarts.
    pub cache_fully: bool,
}

/// A running VM. Its processes die with the host process.
pub struct Vm {
    cloud_hypervisor: Child,
    /// passt and one virtiofsd per share.
    _helpers: Vec<Child>,
}

impl Vm {
    /// Starts the host services for the guest (ssh-agent, nix-daemon, port
    /// forwards, `host-vm`), one virtiofsd per share, passt, and then Cloud
    /// Hypervisor.
    pub async fn start(plan: Plan) -> Result<Self> {
        if let Some(upstream) = &plan.ssh_auth_sock {
            serve_ssh_agent(&plan, upstream.clone())?;
        }
        if let Some(nix) = &plan.nix_daemon_socket {
            std::os::unix::fs::symlink(nix, vsock::listener_path(&plan.vsock, ports::NIX_DAEMON))?;
        }
        for &f in &plan.forward_into_guest {
            forward::serve_into_guest(&plan.name, &plan.vsock, f)?;
        }
        for &f in &plan.forward_out_of_guest {
            forward::serve_out_of_guest(&plan.name, &plan.vsock, f).await?;
        }
        host_vm::serve(&plan.name, &plan.vsock, plan.sandbox.clone())?;

        let mut helpers = vec![spawn_passt(&plan)?];
        for fs in &plan.filesystems {
            helpers.push(spawn_virtiofsd(&plan, fs)?);
        }
        wait_for_socket(&plan.net_socket).await?;
        for fs in &plan.filesystems {
            wait_for_socket(&fs.socket).await?;
        }
        Ok(Self {
            cloud_hypervisor: spawn_cloud_hypervisor(&plan)?,
            _helpers: helpers,
        })
    }

    /// Returns the exit status if the VM stopped.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.cloud_hypervisor.try_wait()?)
    }

    /// Stops the VM. virtiofsd and passt exit with it.
    pub async fn stop(mut self) {
        let _ = self.cloud_hypervisor.kill().await;
    }
}

/// Serves the guest's ssh-agent connections. Errors go to the journal.
fn serve_ssh_agent(plan: &Plan, upstream: PathBuf) -> Result<()> {
    let listener = UnixListener::bind(vsock::listener_path(&plan.vsock, ports::SSH_AGENT))?;
    let (name, known_hosts) = (plan.name.clone(), Arc::new(plan.known_hosts.clone()));
    let allow_ssh = plan.allow_ssh;
    let upstream = Arc::new(upstream);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (name, upstream, known_hosts) =
                (name.clone(), upstream.clone(), known_hosts.clone());
            tokio::spawn(async move {
                if let Err(e) =
                    agent::handle(name.clone(), stream, &upstream, &known_hosts, allow_ssh).await
                {
                    journal::log(&name, &format!("ssh-agent: {e:#}"));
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
fn spawn_passt(plan: &Plan) -> Result<Child> {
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
    spawn(cmd, &plan.log_dir.join("passt.log"))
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
fn spawn_virtiofsd(plan: &Plan, fs: &Filesystem) -> Result<Child> {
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
    spawn(cmd, &log)
}

/// Starts Cloud Hypervisor: direct kernel boot, with all devices.
fn spawn_cloud_hypervisor(plan: &Plan) -> Result<Child> {
    let mut cmd = Command::new("cloud-hypervisor");
    cmd.arg("--kernel")
        .arg(&plan.kernel)
        .arg("--initramfs")
        .arg(&plan.initrd)
        .arg("--cmdline")
        .arg(&plan.cmdline)
        // Nested virtualization: /dev/kvm in the guest, e.g. for Cloud
        // Hypervisor's integration tests in a container.
        .arg("--cpus")
        .arg(format!("boot={},nested=on", plan.vcpus))
        // Shared memory is required by virtiofs. Pages are only allocated
        // when the guest uses them.
        .arg("--memory")
        .arg(format!("size={}M,shared=on", plan.memory_mib))
        // Free page reporting gives memory that the guest freed back to the
        // host.
        .arg("--balloon")
        .arg("size=0,free_page_reporting=on")
        .arg("--serial")
        .arg("off")
        .arg("--console")
        .arg(match plan.console_log {
            true => format!("file={}", plan.log_dir.join("console.log").display()),
            false => "off".into(),
        })
        .arg("--net")
        .arg(format!(
            "vhost_user=true,socket={},vhost_mode=client",
            plan.net_socket.display()
        ))
        .arg("--vsock")
        .arg(format!("cid=3,socket={}", plan.vsock.display()))
        .arg("--fs");
    for fs in &plan.filesystems {
        cmd.arg(format!("tag={},socket={}", fs.tag, fs.socket.display()));
    }
    spawn(cmd, &plan.log_dir.join("cloud-hypervisor.log"))
}

/// Spawns a child that dies with this process.
fn spawn(mut cmd: Command, log: &Path) -> Result<Child> {
    let log = File::create(log)?;
    cmd.stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true);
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
