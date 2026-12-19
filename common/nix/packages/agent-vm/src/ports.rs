//! vsock ports between guest and host. Must match `guest.nix`.

/// sshd in the guest. The host connects to it.
pub const SSH: u32 = 22;
/// nix-daemon socket on the host.
pub const NIX_DAEMON: u32 = 1025;
/// ssh-agent proxy on the host, see `agent.rs`.
pub const SSH_AGENT: u32 = 1026;
/// `host-vm` on the host, see `host_vm.rs`.
pub const HOST_VM: u32 = 1027;
/// `--port`: the guest connects to this plus the guest port. Above all
/// fixed ports and the TCP port range, so the sums never collide.
pub const FORWARD_INTO_GUEST: u32 = 0x10000;
/// `--publish`: the host connects to this plus the guest port.
pub const FORWARD_OUT_OF_GUEST: u32 = 0x20000;
