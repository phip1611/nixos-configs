# agent-vm

Runs a coding agent (Claude Code or Codex) in an isolated Cloud Hypervisor
microVM. It feels like a normal local session, but the agent only sees what
you share.

agent-vm is tailored to my workflow, Cloud Hypervisor development in Rust:
shared Rust toolchains, nested KVM, and Docker for its integration tests.
Most of it works for any project, though. It was built over many iterations
and benchmarks to balance performance, security, and convenience.

```text
agent-vm --agent claude|codex [--dir-ro PATH]... [--dir-rw PATH]...
         [--ssh-hosts] [--nix] [--no-clipboard] [--shell] [AGENT_ARGS...]
```

The current directory (or its Git repository) is shared read-write. All other
arguments go to the agent, e.g. `claude-vm --resume`. Options whose names clash
with agent-vm's, such as `--debug`, go to agent-vm. Put them after `--` to pass
them to the agent: `claude-vm -- --debug`. On NixOS, enable the module
`phip1611.common.agent-vm` instead of using the package directly: it adds
`claude-vm` and `codex-vm` (`agent-vm --agent ...`, with the same options)
for the agents you enable, default directories (`~/dev`, `~/Downloads`, and
`/etc/bootitems` read-only, `~/workloads` read-write for Cloud Hypervisor's
integration tests), and a nix-daemon proxy for `--nix`, see
[Nix in the VM](#nix-in-the-vm).

See [REQUIREMENTS.md](REQUIREMENTS.md) for what it does and
[SECURITY.md](SECURITY.md) for the threat model.

## Setup

- The VM uses the host's tools. The NixOS module installs the enabled
  agents. Without it, install them on the host.
- agent-vm needs these commands in your `PATH`:
  - the agent: `claude` or `codex`, except with `--shell`, and
  - optionally `gh`, for the GitHub token, see below.

  The Nix package brings the rest: `cloud-hypervisor`, `virtiofsd`, `passt`,
  `ssh`, `ssh-keygen`, `mkfs.ext4`, and `xclip` and `wl-paste` for pasting
  images, unless you have your own. A build without it, e.g. with
  `cargo build`, needs them in your `PATH` too.
- Log in to each agent once inside a VM. The logins are stored in
  `~/.local/share/agent-vm/home/` and shared by all VMs. Your settings,
  skills, and the sessions of the current directory come from the host. This
  is one-way: sessions from a VM are not copied back to the host. Codex only
  lists the sessions of the account you are logged in with. Claude sessions
  of paths over 200 characters are not imported.
- `gh` and Git over HTTPS use the token of your host's `gh` login. For fewer
  rights, put a dedicated token into `~/.config/agent-vm/gh-token`.

## Nix in the VM

With `--nix`, `nix build`, `nix shell`, and the like in the VM use the
host's nix-daemon, as an untrusted user. Without it, the VM has no Nix. The
builds run on the host, so `--nix` makes the host's nix-daemon and its build
sandbox part of the isolation boundary, see [SECURITY.md](SECURITY.md).

A trusted user could change what the host runs, e.g. by importing unsigned
store paths. agent-vm uses the first of these that applies:

1. The nix-daemon proxy of the NixOS module, which connects as its own
   user. agent-vm checks that the nix-daemon doesn't trust it.
2. The host's nix-daemon directly, if it doesn't trust you, i.e. you are not
   in its `trusted-users`.
3. None: agent-vm stops with an error.

## How It Works

![Architecture](ARCHITECTURE.svg)

- **Boot:** direct kernel boot of a NixOS guest. The root file system is a
  tmpfs, and `/nix/store` comes read-only from the host. The guest's only
  disk is a scratch disk for large files that don't need to last, such as
  Docker's images and `/var/tmp`: new for each VM, a sparse, deleted file on
  the host.
- **Cloud Hypervisor** runs with its seccomp filter and Landlock: it can
  only use the system calls and files that it needs for the VM.
- **Shares:** one unprivileged, sandboxed `virtiofsd` per directory, mounted
  at the same path as on the host. The guest's home directory is
  `~/.local/share/agent-vm/home/`. `/tmp/agent-vm/` is shared by all VMs.
  The guest caches `/nix/store` and the toolchains (`~/.rustup`,
  `~/.cargo/bin`) fully, so it sees changes to them only after a restart.
- **Terminal:** the host connects to the guest's sshd via vsock, with keys
  generated per VM.
- **Network:** passt gives the guest the host's network, except for the
  host's loopback services. DNS goes to the host's resolver.
- **SSH key and Nix:** proxies on the host forward signature requests to the
  host's ssh-agent and, with `--nix`, builds to the host's nix-daemon. Without
  `--ssh-hosts`, the ssh-agent proxy only allows Git signatures and logins
  as `git`, e.g. `git push` via SSH.
- **Clipboard:** the guest's `xclip` asks a proxy on the host for the
  clipboard's image, which is what Claude Code runs on Ctrl+V. The proxy
  never sends text, as the VM can ask at any time: text pastes through the
  terminal.
- **VMs:** the guest has `/dev/kvm`, so the agent can run VMs nested in its
  VM, also in containers.
- **Resources:** the VM runs at the lowest CPU priority, and the kernel kills
  it first under memory pressure. Free page reporting returns unused guest
  memory to the host.
  The NixOS module enables transparent huge pages for shared memory that
  asks for them, such as the VM's memory.

## Debugging

- `--debug`, e.g. `claude-vm --debug`, shows SSH details and keeps the VM's
  logs (console, Cloud Hypervisor, virtiofsd, passt) in
  `$XDG_RUNTIME_DIR/agent-vm/<name>/`. They stay until you remove them or
  log out.
- `journalctl --user -t agent-vm` shows each VM's project, resources,
  shares, boot time, and how its session ended. It also shows every use of
  the SSH key, refused ones included, and host processes of the VM that
  exited early, e.g. a crashed virtiofsd.
- If Cloud Hypervisor stops for a forbidden system call, the journal shows
  the call.

## TODO

- IDE integrations via MCP, e.g. RustRover's MCP server as a default in the
  NixOS module. This needs a forward of selected host ports into the VM
  (`--port`), and care: such servers can run commands on the host.
- Export `claude-vm` and `codex-vm` as flake packages, so that they work
  without the NixOS module.
- NixOS VM tests in `nix flake check`: a smoke test and a broad test, both
  with `--shell`, as CI has no agent logins.
- Import the agents' sessions in a way that depends less on their file
  layouts.
- Paste images into Codex. It reads the clipboard via Wayland and X11
  directly, not via `xclip`.
- Support opencode. It keeps its sessions in SQLite, which makes importing
  them harder.
- Log more when a virtiofsd exits after a signal. Today, the journal only
  shows its exit status and "no output".
- Let several users of a host start VMs. Today, `/tmp/agent-vm/` belongs to
  the first one.
