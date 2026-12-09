//! vsock ports between guest and host. Must match `guest.nix`.

/// sshd in the guest. The host connects to it.
pub const SSH: u32 = 22;
/// nix-daemon socket on the host.
pub const NIX_DAEMON: u32 = 1025;
/// ssh-agent proxy on the host, see `agent.rs`.
pub const SSH_AGENT: u32 = 1026;
