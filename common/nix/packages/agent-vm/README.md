# agent-vm

Runs a coding agent in an isolated Cloud Hypervisor microVM. It feels like a
normal local session, but the agent only sees what you share.

```text
agent-vm [COMMAND...]
```

Starts a shell in a new VM, or runs COMMAND there. Only `/nix/store` is shared
with the VM.

See [REQUIREMENTS.md](REQUIREMENTS.md) for what it does and
[SECURITY.md](SECURITY.md) for the threat model.

## How It Works

- **Boot:** direct kernel boot of a disk-less NixOS guest. The root file
  system is a tmpfs, and `/nix/store` comes read-only from the host.
- **Terminal:** the host connects to the guest's sshd via vsock, with keys
  generated per VM.
- **Resources:** the VM runs in its own systemd scope with idle CPU and IO
  priority. Free page reporting returns unused guest memory to the host.

## Debugging

- `--debug` shows SSH details and keeps the VM's logs (console, Cloud
  Hypervisor, virtiofsd) in `$XDG_RUNTIME_DIR/agent-vm/<name>/`.
