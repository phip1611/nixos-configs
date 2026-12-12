# claude-vm

Runs Claude Code in an isolated Cloud Hypervisor microVM. It feels like a
normal local `claude` session, but the agent only sees what you share.

```text
claude-vm [--dir-ro PATH]... [--dir-rw PATH]... [--shell] [CLAUDE_ARGS...]
```

The current directory (or its Git repository) is shared read-write. All other
arguments go to Claude, e.g. `claude-vm --resume`. On NixOS, enable the module
`phip1611.common.claude-vm` instead of using the package directly: it adds
default directories (`~/dev` and `~/Downloads` read-only) and the nix-daemon
proxy that VMs need for Nix.

See [REQUIREMENTS.md](REQUIREMENTS.md) for what it does and
[SECURITY.md](SECURITY.md) for the threat model.

## Setup

- Log in to Claude once inside a VM. The login is stored in
  `~/.local/share/claude-vm/home/` and shared by all VMs. Your Claude
  settings and the sessions of the current directory come from the host.
- For `gh`, put a dedicated GitHub token into `~/.config/claude-vm/gh-token`.

## How It Works

![Architecture](ARCHITECTURE.svg)

- **Boot:** direct kernel boot of a disk-less NixOS guest. The root file
  system is a tmpfs, and `/nix/store` comes read-only from the host.
- **Shares:** one unprivileged, sandboxed `virtiofsd` per directory, mounted
  at the same path as on the host. The guest's home directory is
  `~/.local/share/claude-vm/home/`. `/tmp/claude-vm/` is shared by all VMs.
- **Terminal:** the host connects to the guest's sshd via vsock, with keys
  generated per VM.
- **Network:** passt gives the guest the host's network, except for the
  host's loopback services. DNS goes to the host's resolver.
- **SSH key and Nix:** proxies on the host forward signature requests to the
  host's ssh-agent and builds to the host's nix-daemon.
- **Resources:** the VM runs in its own systemd scope with idle CPU and IO
  priority. Free page reporting returns unused guest memory to the host.

## Debugging

- `claude-vm --debug` shows SSH details and keeps the VM's logs (console,
  Cloud Hypervisor, virtiofsd, passt) in `$XDG_RUNTIME_DIR/claude-vm/<name>/`.
- `journalctl --user -t claude-vm` shows every use of the SSH key.
