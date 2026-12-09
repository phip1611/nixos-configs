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

mod host;
mod session;
mod vm;

use std::process::ExitCode;

/// Runs agent-vm and reports errors.
fn main() -> ExitCode {
    host::main().unwrap_or_else(|e| {
        eprintln!("agent-vm: {e:#}");
        ExitCode::FAILURE
    })
}
