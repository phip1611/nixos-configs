//! vsock ports between guest and host. Must match `guest.nix`.

/// sshd in the guest. The host connects to it.
pub const SSH: u32 = 22;
/// ssh-agent proxy on the host, see `agent.rs`.
pub const SSH_AGENT: u32 = 1026;
