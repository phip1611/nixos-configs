//! agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM.
//!
//! See REQUIREMENTS.md and SECURITY.md for what it does and why, and
//! README.md for an overview of how it works.
//!
//! For now, `agent-vm` boots the guest, a NixOS system (`guest.nix`), with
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

/// Entry point for all roles of the binary: the `agent-vm` command and its
/// internal helper.
///
/// Normally, the user runs `agent-vm` on the host (`host::main`). A hidden
/// first argument selects a helper instead. With `__vsock-connect`, the
/// binary is the SSH `ProxyCommand` that connects ssh on the host to the
/// guest's sshd over vsock (`vsock`).
///
/// The helper needs no extra package: agent-vm passes its own path to ssh.
/// Errors of both roles end up here.
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.first().and_then(|a| a.to_str()) {
        Some("__vsock-connect") => vsock::connect_main(&args[1..]),
        _ => host::main(),
    };
    result.unwrap_or_else(|e| {
        eprintln!("agent-vm: {e:#}");
        ExitCode::FAILURE
    })
}
