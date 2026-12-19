//! agent-vm: runs a coding agent (Claude Code, Codex, or opencode) in an
//! isolated Cloud Hypervisor microVM.
//!
//! See REQUIREMENTS.md and SECURITY.md for what it does and why, and
//! README.md for an overview of how it works.
//!
//! On the host, `agent-vm`:
//!
//! 1. plans the shares (`shares`) and writes the guest's per-VM config
//!    (`session`),
//! 2. moves itself into a low-priority systemd scope and starts one
//!    virtiofsd per share, passt, and Cloud Hypervisor (`vm`),
//! 3. serves the guest's ssh-agent connections (`agent`, `journal`) and
//!    port forwards (`forward`), and
//! 4. runs the agent in the guest via SSH over vsock (`host`, `vsock`).
//!
//! The guest is a NixOS system (`guest.nix`). At boot, `guest-setup.sh`
//! reads the per-VM config and sets up the user and the mounts.
//!
//! The binary also serves as its own SSH `ProxyCommand`
//! (`__vsock-connect`), and as `host-vm` in the guest (`__host-vm`), which
//! runs VMs on the host instead of nested (`host_vm`).

mod agent;
mod banner;
mod forward;
mod host;
mod host_vm;
mod journal;
mod ports;
mod session;
mod shares;
mod vm;
mod vsock;

use std::process::ExitCode;

/// Entry point for all roles of the binary: the `agent-vm` command and its
/// internal helpers.
///
/// Normally, the user runs `agent-vm` on the host (`host::main`). A hidden
/// first argument selects a helper instead. With `__vsock-connect`, the
/// binary is the SSH `ProxyCommand` that connects ssh on the host to the
/// guest's sshd over vsock (`vsock`). With `__host-vm`, it is `host-vm` in
/// the guest, which asks the host to run a program such as a VM (`host_vm`).
///
/// The helpers need no extra package: agent-vm passes its own path to ssh,
/// and the guest gets the binary for `host-vm` from the host's store. Errors
/// of all roles end up here, with the role's name as prefix.
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (name, result) = match args.first().and_then(|a| a.to_str()) {
        Some("__vsock-connect") => ("agent-vm", vsock::connect_main(&args[1..])),
        Some("__host-vm") => ("host-vm", host_vm::client_main(&args[1..])),
        _ => ("agent-vm", host::main()),
    };
    result.unwrap_or_else(|e| {
        eprintln!("{name}: {e:#}");
        ExitCode::FAILURE
    })
}
