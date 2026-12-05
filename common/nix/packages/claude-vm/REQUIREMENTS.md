# claude-vm: Requirements

`claude-vm` runs Claude Code in a Cloud Hypervisor microVM. It feels like a
normal local `claude` session, but the agent only sees what you share. See
[SECURITY.md](SECURITY.md) for the threat model.

## Session

- One VM per call, several at once. Ready in about 4 s. Closing the
  terminal stops the VM and everything it started.
- Same environment as on the host: user, UID, home path, shell, tools,
  dotfiles, global `CLAUDE.md`, Claude settings, and Nix settings.
- Claude state (login, sessions) lives in `~/.local/share/claude-vm/home/`,
  shared by all VMs. Each start imports the host's Claude settings and the
  host's sessions of the current directory (one-way), so `claude-vm --resume`
  can continue them.
- Remote Control works. Each VM's hostname is `claude-vm-<project>`.
- No config file. vCPUs and memory follow the host (`nproc`, all RAM).
  System-wide defaults come from the NixOS module.

## Files

- Shared at the same path as on the host: the current directory and each
  `--dir-rw` read-write, each `--dir-ro` read-only. In a Git repository or
  worktree, the whole repository and its Git directory are writable.
- Never shared: `/`, `$HOME`, and anything that contains or lies inside
  secrets or code the host runs (`~/.ssh`, `~/.gnupg`,
  `~/.local/share/keyrings`, `~/.claude`, `~/.config/gh`, `~/.cargo`,
  `~/.rustup`, `~/.config/claude-vm`, the VM state).
- `/tmp/claude-vm/` is shared by all VMs at the same path: for Git worktrees
  and to exchange files between agents. The rest of the guest's `/tmp` is
  lost when the VM stops.
- The host's Rust toolchains are available read-only. The VM has its own
  cargo home.

## Network, SSH, and Nix

- Same network as the host, except for the host's loopback services.
- SSH via the host's ssh-agent: the key never enters the VM. Commits are
  signed with it. Every use is logged: `journalctl --user -t claude-vm`.
- `gh` uses a dedicated token from `~/.config/claude-vm/gh-token`.
- Nix builds run on the host's nix-daemon as an untrusted user.

## Resources

- Idle CPU and IO priority, in its own systemd scope. Under memory pressure,
  VMs are swapped and killed first.
- Memory the guest frees, and the file cache of an idle VM, go back to the
  host.

## Not Supported

- Claude Code's local session messaging between VMs. Several agents in one
  VM work as usual.
- Pasting images, IDE integrations, Claude in Chrome, and GUI applications.
