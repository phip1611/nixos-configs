//! claude-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
//!
//! For now, `claude-vm` boots the guest, a NixOS system (`guest.nix`), with
//! its console in the terminal (`host`, `vm`).
//!
//! Each VM gets a per-VM config (`session`). At boot, `guest-setup.sh`
//! reads it and creates the user. The guest also runs sshd on vsock, with
//! keys generated for each VM.

mod host;
mod session;
mod vm;

use std::process::ExitCode;

/// Runs claude-vm and reports errors.
fn main() -> ExitCode {
    host::main().unwrap_or_else(|e| {
        eprintln!("claude-vm: {e:#}");
        ExitCode::FAILURE
    })
}
