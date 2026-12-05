//! claude-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
//!
//! For now, `claude-vm` boots the guest, a NixOS system (`guest.nix`), with
//! its console in the terminal (`host`, `vm`).

mod host;
mod vm;

use std::process::ExitCode;

/// Runs claude-vm and reports errors.
fn main() -> ExitCode {
    host::main().unwrap_or_else(|e| {
        eprintln!("claude-vm: {e:#}");
        ExitCode::FAILURE
    })
}
