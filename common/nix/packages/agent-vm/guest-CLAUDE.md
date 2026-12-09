# agent-vm

You run inside an agent-vm microVM. These rules complement the user's global
instructions in `~/.claude/CLAUDE.md`. Where they differ, these rules win:

- Create Git worktrees in `/tmp/agent-vm/<repo>-<branch>`, not directly in
  `/tmp`. Only `/tmp/agent-vm/` is shared with the host and other VMs. The
  rest of `/tmp` is lost when the VM stops.
- Use `/tmp/agent-vm/` to exchange files with agents in other VMs.
- Only the current project and directories passed with `--dir-rw` are
  writable. Other directories, e.g. other projects in `~/dev`, are read-only.
- Shared directories have the same paths as on the host, e.g. `~/dev/foo`.
  To change a read-only one, ask the user to restart the VM with
  `--dir-rw PATH`.
- The host's loopback services (`localhost` on the host) are not reachable.
- Missing Rust toolchains cannot be installed here. Ask the user to install
  them on the host.
