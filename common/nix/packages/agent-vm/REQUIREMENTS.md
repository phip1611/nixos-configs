# agent-vm: Requirements

`agent-vm` runs a coding agent in a Cloud Hypervisor microVM. It feels like a
normal local session, but the agent only sees what you share. See
[SECURITY.md](SECURITY.md) for the threat model.

## Session

- One VM per call, several at once. Ready in about 4 s. Closing the
  terminal stops the VM and everything it started.
- Same environment as on the host: user, UID, home path, shell, tools,
  dotfiles, and Nix settings.
- The VM's home directory is `~/.local/share/agent-vm/home/`, shared by all
  VMs.
- Each VM's hostname is `agent-vm-<project>`.
- No config file. vCPUs and memory follow the host (`nproc`, all RAM).
  System-wide defaults come from the NixOS module.

## Files

- Shared at the same path as on the host: the current directory and each
  `--dir-rw` read-write, each `--dir-ro` read-only. In a Git repository or
  worktree, the whole repository and its Git directory are writable.
- Never shared: `/`, `$HOME`, and anything that contains or lies inside
  secrets or code the host runs (`~/.ssh`, `~/.gnupg`,
  `~/.local/share/keyrings`, `~/.claude`, `~/.config/gh`, `~/.cargo`,
  `~/.rustup`, the VM state).
- `/tmp/agent-vm/` is shared by all VMs at the same path: for Git worktrees
  and to exchange files between agents. The rest of the guest's `/tmp` is
  lost when the VM stops.
- The host's Rust toolchains are available read-only. The VM has its own
  cargo home.

## Network, SSH, and Nix

- Same network as the host, except for the host's loopback services.
- `--port PORT[:GUEST_PORT]` makes a host service on the host's loopback
  reachable on the VM's `127.0.0.1`, at the same port by default.
  `--publish PORT[:HOST_PORT]` does the reverse: a VM service becomes
  reachable on the host's `127.0.0.1`. TCP only.
- SSH via the host's ssh-agent: the key never enters the VM. Commits and tags
  are signed with it. SSH logins, e.g. `git push` via SSH, need `--ssh`.
  Without it, Git uses HTTPS for GitHub. Every use is logged:
  `journalctl --user -t agent-vm`.
- Nix builds run on the host's nix-daemon as an untrusted user. This needs
  the NixOS module. Without it, `agent-vm` prints a hint.

## Resources

- Idle CPU and IO priority, in its own systemd scope. Under memory pressure,
  the kernel kills VMs first.
- Memory the guest frees, and the file cache of an idle VM, go back to the
  host.
- The NixOS module sets the host's transparent huge pages for shared memory
  (`shmem_enabled`) to `advise`, for faster VMs.
