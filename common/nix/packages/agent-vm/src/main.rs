//! agent-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
//!
//! For now, `agent-vm` boots the guest, a NixOS system (`guest.nix`), with
//! its console in the terminal (`host`, `vm`).

mod host;
mod vm;

use std::process::ExitCode;

/// Runs agent-vm and reports errors.
fn main() -> ExitCode {
    host::main().unwrap_or_else(|e| {
        eprintln!("agent-vm: {e:#}");
        ExitCode::FAILURE
    })
}
