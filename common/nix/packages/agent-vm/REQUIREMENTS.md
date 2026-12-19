# agent-vm: Requirements

`agent-vm` runs a coding agent in a Cloud Hypervisor microVM. It feels like a
normal local session, but the agent only sees what you share. See
[SECURITY.md](SECURITY.md) for the threat model.

## Session

- One VM per call, several at once. Ready in about 4 s. Closing the
  terminal stops the VM and everything it started.
- Same user, UID, and home path as on the host.
- No config file. vCPUs and memory follow the host (`nproc`, all RAM).

## Resources

- Idle CPU and IO priority, in its own systemd scope. Under memory pressure,
  the kernel kills VMs first.
- Memory the guest frees, and the file cache of an idle VM, go back to the
  host.
