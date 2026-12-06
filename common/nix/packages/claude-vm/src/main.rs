//! claude-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
//!
//! See REQUIREMENTS.md and SECURITY.md for what it does and why, and
//! README.md for an overview of how it works.
//!
//! On the host, `claude-vm`:
//!
//! 1. plans the shares (`shares`) and writes the guest's per-VM config
//!    (`session`),
//! 2. moves itself into a low-priority systemd scope and starts one
//!    virtiofsd per share, passt, and Cloud Hypervisor (`vm`),
//! 3. serves the guest's ssh-agent connections (`agent`, `journal`), and
//! 4. runs Claude in the guest via SSH over vsock (`host`, `vsock`).
//!
//! The guest is a NixOS system (`guest.nix`). At boot, `guest-setup.sh`
//! reads the per-VM config and sets up the user and the mounts.
//!
//! The binary also serves as its own SSH `ProxyCommand`
//! (`__vsock-connect`).

mod agent;
mod banner;
mod host;
mod journal;
mod ports;
mod session;
mod shares;
mod vm;
mod vsock;

use std::process::ExitCode;

/// Dispatches between the SSH `ProxyCommand` mode and the normal CLI.
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.first().and_then(|a| a.to_str()) {
        Some("__vsock-connect") => vsock::connect_main(&args[1..]),
        _ => host::main(),
    };
    result.unwrap_or_else(|e| {
        eprintln!("claude-vm: {e:#}");
        ExitCode::FAILURE
    })
}
