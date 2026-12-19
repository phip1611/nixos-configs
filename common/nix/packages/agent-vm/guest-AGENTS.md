# agent-vm

You run inside an agent-vm microVM. These rules complement the user's global
instructions. Where they differ, these rules win:

- Create Git worktrees in `/tmp/agent-vm/<repo>-<branch>`, not directly in
  `/tmp`. Only `/tmp/agent-vm/` is shared with the host and other VMs. The
  rest of `/tmp` is lost when the VM stops.
- Use `/tmp/agent-vm/` to exchange files with agents in other VMs.
- Only the current project and directories passed with `--dir-rw` are
  writable. Other directories, e.g. other projects in `~/dev`, are read-only.
- Shared directories have the same paths as on the host, e.g. `~/dev/foo`.
  To change a read-only one, ask the user to restart the VM with
  `--dir-rw PATH`.
- The host's loopback services (`localhost` on the host) are not reachable,
  except for ports the user forwarded with `--port`. They appear on
  `127.0.0.1` in the VM.
- SSH logins, e.g. `ssh` or `git push` via SSH, only work if the user started
  the VM with `--ssh`. Without it, Git uses HTTPS and the GitHub token for
  GitHub. Signing commits and tags always works.
- Run VMs (Cloud Hypervisor, QEMU, or your own builds of them) with
  `host-vm PROGRAM ARGS...`. They run on the host with KVM. The host only
  has `/nix/store` and the shared directories, so the program, kernels, and
  disk images must be there, e.g. in `/tmp/agent-vm/`.
  The output goes to a log file in `/tmp/agent-vm/host-vms/`, `host-vm -v`
  shows which one.
- For networking tests, all `host-vm` programs of this VM share a private
  network with the multi-queue tap devices tap0-tap3. The host side has
  192.0.2.1/26, 192.0.2.65/26, 192.0.2.129/26, and 192.0.2.193/26, and
  routes between the taps. Guests use a static address from the tap's /26,
  with the tap's address as gateway, e.g. 192.0.2.2/26 via 192.0.2.1 on
  tap0. With Cloud Hypervisor: `--net tap=tap0,num_queues=4` (multi-queue
  taps need at least 4, and as many vCPUs as queue pairs). This network has
  no internet, and this VM can't reach it: run tools such as `ping` or `ssh`
  with `host-vm` too.
- `/dev/kvm` is also available in this VM (nested virtualization), e.g. for
  VM tests in containers. `host-vm` programs can't use the tap devices of
  nested VMs, and vice versa.
- You have passwordless `sudo`. Changes outside the shared directories are
  lost when the VM stops.
- Rootless Podman is available, also as `docker`. Images are kept in RAM and
  are lost when the VM stops.
- Missing Rust toolchains cannot be installed here. Ask the user to install
  them on the host.
