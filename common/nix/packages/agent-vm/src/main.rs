//! agent-vm: runs a coding agent (Claude Code or Codex) in an isolated
//! Cloud Hypervisor microVM.
//!
//! See REQUIREMENTS.md and SECURITY.md for what it does and why, and
//! README.md for an overview of how it works.
//!
//! On the host, `agent-vm`:
//!
//! 1. plans the shares (`shares`) and writes the guest's per-VM config
//!    (`session`, `codex`),
//! 2. lowers its own and its children's priority and starts one
//!    virtiofsd per share, passt, and Cloud Hypervisor (`vm`),
//! 3. serves the guest's ssh-agent connections (`agent`, `journal`), and
//! 4. runs the agent in the guest via SSH over vsock (`host`, `vsock`).
//!
//! The guest is a NixOS system (`guest.nix`). At boot, `guest-setup.sh`
//! reads the per-VM config and sets up the user and the mounts.
//!
//! The binary also serves as its own SSH `ProxyCommand`
//! (`__vsock-connect`).

mod agent;
mod banner;
mod clipboard;
mod codex;
mod host;
mod journal;
mod ports;
mod run_dir;
mod scratch;
mod session;
mod shares;
mod vm;
mod vsock;

use std::env;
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
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = match args.first().and_then(|a| a.to_str()) {
        Some("__vsock-connect") => vsock::connect_main(&args[1..]),
        _ => host::main(),
    };
    result.unwrap_or_else(|e| {
        eprintln!("agent-vm: {e:#}");
        ExitCode::FAILURE
    })
}
