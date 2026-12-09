//! vsock ports between guest and host. Must match `guest.nix`.

/// sshd in the guest. The host connects to it.
pub const SSH: u32 = 22;
