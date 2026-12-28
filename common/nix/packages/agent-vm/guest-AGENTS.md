# agent-vm

You run inside an agent-vm microVM. These rules complement the user's global
instructions. Where they differ, these rules win:

- `$AGENT_VM_ARGS` holds the arguments that the user started agent-vm with,
  e.g. `--agent claude --dir-rw ~/foo --nix`. The options below, such as
  `--dir-rw`, `--ssh-hosts`, and `--nix`, refer to them.
- Create Git worktrees in `/tmp/agent-vm/<repo>-<branch>`, not directly in
  `/tmp`. Only `/tmp/agent-vm/` is shared with the host and other VMs. The
  rest of `/tmp` is lost when the VM stops.
- Use `/tmp/agent-vm/` to exchange files with agents in other VMs.
- You can't write to the host's clipboard. If the user wants to copy
  something and copying in the terminal doesn't work, write it to a file in
  `/tmp/agent-vm/` and tell them the path.
- Only the current project and directories passed with `--dir-rw` are
  writable. Other directories, e.g. other projects in `~/dev`, are read-only.
- Shared directories have the same paths as on the host, e.g. `~/dev/foo`.
  To change a read-only one, ask the user to restart the VM with
  `--dir-rw PATH`.
- The host's loopback services (`localhost` on the host) are not reachable.
- Git via SSH, e.g. `git push`, and signing commits and tags work. Other SSH
  logins, e.g. `ssh HOST`, only work if the user started the VM with
  `--ssh-hosts`.
- You have passwordless `sudo`.
- Docker is available, rootful.
- Put large files that don't need to last, e.g. build outputs, in
  `/var/tmp` instead of `/tmp`: `/var/tmp` is on a disk, `/tmp` takes the
  VM's RAM.
- `/dev/kvm` is available in this VM (nested virtualization): run VMs, e.g.
  Cloud Hypervisor or QEMU, directly or in containers.
- Nested VMs are much slower than VMs on the host, especially with a lot of
  I/O. Before you start such a workload, tell the user and suggest
  alternatives, e.g. that they run it on the host.
- Everything outside the shared directories is lost when the VM stops, e.g.
  changes made with `sudo`, Docker's images, and `/var/tmp`.
- Your global settings (`~/.claude/settings.json`, `~/.codex/config.toml`)
  are a copy of the host's, made at each start. Changes to them are lost
  when the VM stops. Ask the user to change them on the host.
- Nix uses the host's nix-daemon, but only if the user started the VM with
  `--nix`. If `/nix/var/nix/daemon-socket/socket` doesn't exist, this VM has
  no Nix. Ask the user to restart the VM with `--nix` instead of working
  around it.
- Missing Rust toolchains cannot be installed here. Ask the user to install
  them on the host.
