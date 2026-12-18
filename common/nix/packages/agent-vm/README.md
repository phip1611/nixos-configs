# agent-vm

Runs a coding agent in an isolated Cloud Hypervisor microVM. It feels like a
normal local session, but the agent only sees what you share.

```text
agent-vm [--dir-ro PATH]... [--dir-rw PATH]... [--port PORT[:GUEST_PORT]]...
         [--publish PORT[:HOST_PORT]]... [--ssh] [COMMAND...]
```

The current directory (or its Git repository) is shared read-write. Without
COMMAND, `agent-vm` starts a shell. On NixOS, enable the module
`phip1611.common.agent-vm` instead of using the package directly: it adds
default directories (`~/dev` and `~/Downloads` read-only) and the nix-daemon
proxy that VMs need for Nix.

See [REQUIREMENTS.md](REQUIREMENTS.md) for what it does and
[SECURITY.md](SECURITY.md) for the threat model.

## How It Works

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
- **Resources:** the VM runs in its own systemd scope with idle CPU and IO
  priority. Free page reporting returns unused guest memory to the host.
  The NixOS module enables transparent huge pages for shared memory that
  asks for them, such as the VM's memory.

## Debugging

- `--debug` shows SSH details and keeps the VM's logs (console, Cloud
  Hypervisor, virtiofsd, passt) in `$XDG_RUNTIME_DIR/agent-vm/<name>/`.
- `journalctl --user -t agent-vm` shows every use of the SSH key,
  refused ones included, and failed port forwards.
