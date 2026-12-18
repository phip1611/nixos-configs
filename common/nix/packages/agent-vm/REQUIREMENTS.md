# agent-vm: Requirements

`agent-vm` runs a coding agent in a Cloud Hypervisor microVM. It feels like a
normal local session, but the agent only sees what you share. See
[SECURITY.md](SECURITY.md) for the threat model.

## Session

- Agents: Claude Code (`claude-vm`), Codex (`codex-vm`), and opencode
  (`opencode-vm`), like all tools from the host. The NixOS module installs
  each enabled agent from nixpkgs-unstable, with its command. Each gets the
  VM's rules (`/tmp`, writable directories, network) in addition to the
  user's instructions.
- One VM per call, several at once. Ready in about 4 s. Closing the
  terminal stops the VM and everything it started.
- Same environment as on the host: user, UID, home path, shell, tools,
  dotfiles, the agents' global instructions, and Nix settings.
- Passwordless `sudo`, rootless Podman (also as `docker`), and `/dev/kvm`
  (nested virtualization) in the VM, for example for Cloud Hypervisor's
  integration tests in their container.
- Agent state (logins, sessions) lives in `~/.local/share/agent-vm/home/`,
  shared by all VMs. For Claude, each start imports the host's settings and
  the host's sessions of the current directory (one-way), so
  `claude-vm --resume` can continue them.
- Remote Control works. Each VM's hostname is `agent-vm-<project>`.
- No config file. vCPUs and memory follow the host (`nproc`, all RAM).
  System-wide defaults come from the NixOS module.

## Files

- Shared at the same path as on the host: the current directory and each
  `--dir-rw` read-write, each `--dir-ro` read-only. In a Git repository or
  worktree, the whole repository and its Git directory are writable.
- Never shared: `/`, `$HOME`, and anything that contains or lies inside
  secrets or code the host runs (`~/.ssh`, `~/.gnupg`,
  `~/.local/share/keyrings`, `~/.claude`, `~/.codex`, opencode's
  directories, `~/.config/gh`, `~/.cargo`, `~/.rustup`, `~/.config/agent-vm`,
  the VM state).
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
  Without it, Git uses HTTPS and the GitHub token for GitHub. Every use is
  logged: `journalctl --user -t agent-vm`.
- `gh` and Git over HTTPS use the token of the host's `gh` login, or a
  dedicated token from `~/.config/agent-vm/gh-token` if it exists. Only the
  token enters the VM, not `~/.config/gh`.
- Nix builds run on the host's nix-daemon as an untrusted user. This needs
  the NixOS module. Without it, `agent-vm` prints a hint.

## VMs

- VMs that the agent starts with `host-vm PROGRAM ARGS...` in the guest run
  on the host. Any program works, e.g. Cloud Hypervisor or QEMU from Nix or
  the agent's own builds of them.
- The program sees what the guest sees (shares, `/nix/store`), plus
  `/dev/kvm`. No user namespaces, and a seccomp filter. Each start is logged.
- For networking tests, the programs of one agent VM share a private network
  with the tap devices tap0-tap3, with the same addresses as with the
  `dev-test-taps` module. Without root on the host, without other network,
  and separate for each agent VM, so parallel agents don't collide.
- The output goes to a log file in `/tmp/agent-vm/host-vms/<hostname>/`.
  The program stops with `host-vm` and with the session.
- The NixOS module allows userfaultfd for all users (`userfaultfd`), e.g.
  for Cloud Hypervisor's on-demand restore of snapshots.

## Resources

- Idle CPU and IO priority, in its own systemd scope. Under memory pressure,
  the kernel kills VMs first.
- Memory the guest frees, and the file cache of an idle VM, go back to the
  host.
- The NixOS module sets the host's transparent huge pages for shared memory
  (`shmem_enabled`) to `advise`, for faster VMs.

## Not Supported

- Claude Code's local session messaging between VMs. Several agents in one
  VM work as usual.
- Pasting images, IDE integrations, Claude in Chrome, and GUI applications.
