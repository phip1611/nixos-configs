//! vsock ports between guest and host. Must match `guest.nix`.

/// sshd in the guest. The host connects to it.
pub(crate) const SSH: u32 = 22;
/// nix-daemon socket on the host.
pub(crate) const NIX_DAEMON: u32 = 1025;
/// ssh-agent proxy on the host, see `agent.rs`.
pub(crate) const SSH_AGENT: u32 = 1026;
/// Clipboard proxy on the host, see `clipboard.rs`.
pub(crate) const CLIPBOARD: u32 = 1027;
