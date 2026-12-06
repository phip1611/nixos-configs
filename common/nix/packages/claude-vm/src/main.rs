//! claude-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
//!
//! For now, `claude-vm` boots the guest, a NixOS system (`guest.nix`), with
//! its console in the terminal (`host`, `vm`).
//!
//! Each VM gets a per-VM config (`session`). At boot, `guest-setup.sh`
//! reads it and creates the user. The guest also runs sshd on vsock, with
//! keys generated for each VM.
//!
//! The binary also serves as its own SSH `ProxyCommand`
//! (`__vsock-connect`).

mod host;
mod session;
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
