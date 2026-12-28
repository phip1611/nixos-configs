# agent-vm: Requirements

`agent-vm` runs a coding agent in a Cloud Hypervisor microVM. It feels like a
normal local session, but the agent only sees what you share. See
[SECURITY.md](SECURITY.md) for the threat model.

## Session

- Agents: Claude Code (`claude-vm`) and Codex (`codex-vm`), like all tools
  from the host. The NixOS module installs each enabled agent from
  nixpkgs-unstable, with its command. Each gets the VM's rules (`/tmp`,
  writable directories, network) in addition to the user's instructions,
  and agent-vm's arguments in `$AGENT_VM_ARGS`.
- One VM per call, several at once. Ready in about 4 s. Closing the
  terminal stops the VM and everything it started.
- Same environment as on the host: user, UID, home path, shell, tools,
  dotfiles, the agents' global instructions, and Nix settings.
- Passwordless `sudo`, rootful Docker, and `/dev/kvm` (nested
  virtualization) in the VM, for example for Cloud Hypervisor's integration
  tests in their container.
- Large files that don't need to last, e.g. Docker's images and `/var/tmp`,
  don't take the VM's RAM: they live on a scratch disk that is new for each
  VM, a sparse file on the host's disk.
- Agent state (logins, sessions) lives in `~/.local/share/agent-vm/home/`,
  shared by all VMs. Each start imports the host's settings, skills, and
  sessions of the current directory (one-way), so `claude-vm --resume` and
  `codex-vm resume` can continue them.
- Remote Control works. Each VM's hostname is `agent-vm-<project>`.
- Ctrl+V pastes images from the host's clipboard into Claude Code. Text
  pastes through the terminal. Claude Code copies via OSC 52, if the
  terminal supports it. Otherwise, the agent can write the text to a file
  in `/tmp/agent-vm/`.
- No config file. vCPUs and memory follow the host (`nproc`, all RAM).
  System-wide defaults come from the NixOS module.

## Files

- Shared at the same path as on the host: the current directory and each
  `--dir-rw` read-write, each `--dir-ro` read-only. In a Git repository or
  worktree, the whole repository, its Git directory, and all its worktrees
  are writable.
- Never shared: `/`, `$HOME`, and anything that contains or lies inside
  secrets or code the host runs (`~/.ssh`, `~/.gnupg`,
  `~/.local/share/keyrings`, `~/.claude`, `~/.codex`, `~/.config/gh`,
  `~/.cargo`, `~/.rustup`, `~/.config/agent-vm`, the VM state).
- `/tmp/agent-vm/` is shared by all VMs at the same path: for Git worktrees
  and to exchange files between agents. The rest of the guest's `/tmp` is
  lost when the VM stops.
- The host's Rust toolchains are available read-only. The VM has its own
  cargo home.

## Network, SSH, and Nix

- Same network as the host, except for the host's loopback services.
- SSH via the host's ssh-agent: the key never enters the VM. Commits and tags
  are signed with it, and logins as `git` work, e.g. `git push` via SSH.
  Other logins, e.g. `ssh HOST`, need `--ssh-hosts`. Every use is logged:
  `journalctl --user -t agent-vm`.
- `gh` and Git over HTTPS use the token of the host's `gh` login, or a
  dedicated token from `~/.config/agent-vm/gh-token` if it exists. Only the
  token enters the VM, not `~/.config/gh`.
- Nix only with `--nix`: builds run on the host's nix-daemon as an untrusted
  user, via the NixOS module's proxy, or directly if the daemon doesn't trust
  the user. Otherwise, agent-vm stops with an error.

## Resources

- The lowest CPU priority (nice). Under memory pressure, the kernel kills VMs
  first.
- Memory the guest frees, and the file cache of an idle VM, go back to the
  host.
- The NixOS module sets the host's transparent huge pages for shared memory
  (`shmem_enabled`) to `advise`, for faster VMs.

## Not Supported

- Claude Code's local session messaging between VMs. Several agents in one
  VM work as usual.
- Pasting images into Codex, IDE integrations, Claude in Chrome, and GUI
  applications.
