# agent-vm

Runs a coding agent (Claude Code, Codex, or opencode) in an isolated Cloud
Hypervisor microVM. It feels like a normal local session, but the agent only
sees what you share.

```text
agent-vm [--agent claude|codex|opencode] [--dir-ro PATH]... [--dir-rw PATH]...
         [--port PORT[:GUEST_PORT]]... [--publish PORT[:HOST_PORT]]... [--ssh]
         [--shell] [AGENT_ARGS...]
```

The current directory (or its Git repository) is shared read-write. All other
arguments go to the agent, e.g. `claude-vm --resume`. Options whose names clash
with agent-vm's, such as `--debug`, go to agent-vm. Put them after `--` to pass
them to the agent: `claude-vm -- --debug`. On NixOS, enable the module
`phip1611.common.agent-vm` instead of using the package directly: it adds
`claude-vm`, `codex-vm`, and `opencode-vm` (`agent-vm --agent ...`, with the
same options) for the agents you enable, default directories (`~/dev` and
`~/Downloads` read-only), and the nix-daemon proxy that VMs need for Nix.

See [REQUIREMENTS.md](REQUIREMENTS.md) for what it does and
[SECURITY.md](SECURITY.md) for the threat model.

## Setup

- The VM uses the host's tools. The NixOS module installs the enabled
  agents. Without it, install them on the host.
- Log in to each agent once inside a VM. The logins are stored in
  `~/.local/share/agent-vm/home/` and shared by all VMs. For Claude, your
  settings and the sessions of the current directory come from the host. This is
  one-way: sessions from a VM are not copied back to the host.
- `gh` and Git over HTTPS use the token of your host's `gh` login. For fewer
  rights, put a dedicated token into `~/.config/agent-vm/gh-token`.

## How It Works

![Architecture](ARCHITECTURE.svg)

- **Boot:** direct kernel boot of a disk-less NixOS guest. The root file
  system is a tmpfs, and `/nix/store` comes read-only from the host.
- **Shares:** one unprivileged, sandboxed `virtiofsd` per directory, mounted
  at the same path as on the host. The guest's home directory is
  `~/.local/share/agent-vm/home/`. `/tmp/agent-vm/` is shared by all VMs.
  The guest caches `/nix/store` and the toolchains (`~/.rustup`,
  `~/.cargo/bin`) fully, so it sees changes to them only after a restart.
- **Terminal:** the host connects to the guest's sshd via vsock, with keys
  generated per VM.
- **Network:** passt gives the guest the host's network, except for the
  host's loopback services. DNS goes to the host's resolver. `--port` and
  `--publish` forward single TCP ports between the loopback interfaces of
  host and guest, via vsock and `socat` in the guest.
- **SSH key and Nix:** proxies on the host forward signature requests to the
  host's ssh-agent and builds to the host's nix-daemon. Without `--ssh`, the
  ssh-agent proxy only allows Git signatures, and Git in the guest uses
  HTTPS for GitHub.
- **VMs:** the guest has `/dev/kvm` for nested VMs. Alternatively, `host-vm`
  in the guest runs Cloud Hypervisor, QEMU, or own builds of them on the
  host: in a bubblewrap sandbox with `/dev/kvm`, the guest's files, and a
  private network with tap devices.
- **Resources:** the VM runs in its own systemd scope with idle CPU and IO
  priority. Free page reporting returns unused guest memory to the host.
  The NixOS module enables transparent huge pages for shared memory that
  asks for them, such as the VM's memory.

## Debugging

- `--debug`, e.g. `claude-vm --debug`, shows SSH details and keeps the VM's
  logs (console, Cloud Hypervisor, virtiofsd, passt) in
  `$XDG_RUNTIME_DIR/agent-vm/<name>/`.
- `journalctl --user -t agent-vm` shows every use of the SSH key,
  refused ones included, and failed port forwards.
