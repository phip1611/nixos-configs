# agent-vm: Security and Threat Model

`agent-vm` is mainly file system isolation: it protects the files and secrets
on your host from an agent that misbehaves or is manipulated. The agent can read
everything you share with it and change what you share writable.

Most other things stay available to the agent, as on the host: the network, Git
signatures with your SSH key, and Nix builds. The exceptions are the private SSH
key itself, SSH logins without `--ssh`, and the host's loopback services.

## Attacker

The agent inside the VM, e.g. after a prompt injection from a web page, a
downloaded file, or repository content. It controls the whole guest,
including root.

Out of scope: an already compromised host, the agents' services, and bugs in
KVM, Cloud Hypervisor, virtiofsd, or passt. They form the isolation boundary.
For Nix builds, the host's kernel is part of it, see below.

## Threat Model

What a manipulated agent can do, compared to the same agent on the host:

| Threat                                           | Agent on the host    | `agent-vm`                                        |
|--------------------------------------------------|----------------------|---------------------------------------------------|
| Read keys, keyrings, browser data, mail          | yes                  | no                                                |
| Steal the private SSH key                        | yes                  | no: signatures only, each logged                  |
| Become root via Nix `trusted-users`              | yes                  | no: untrusted nix-daemon proxy                    |
| Run programs on the host                         | yes                  | only sandboxed: Nix builds                        |
| Keylogging, clipboard, desktop D-Bus             | yes                  | no                                                |
| Persist on the host (shell rc, units, hooks)     | yes                  | only via the project, see below                   |
| Delete or change files                           | all of `$HOME`       | writable shares only                              |
| Leak files to the internet                       | all of `$HOME`       | all shares                                        |
| Log in to servers as you                         | yes                  | only with `--ssh`, SSH key use is logged          |
| Push to GitHub as you                            | yes                  | only via SSH with `--ssh`                         |
| Reach the LAN, the tailnet, host services        | yes                  | yes, except the host's loopback services          |
| Reach the host's loopback services               | yes                  | `--port` only, and via fixed-output Nix builds    |

## Interfaces Between VM and Host

| Interface       | What the VM gets                           | Restriction                                                  |
|-----------------|--------------------------------------------|--------------------------------------------------------------|
| virtiofs        | Shared directories                         | Read-only or read-write as chosen. Never secrets             |
| virtiofs        | `/nix/store`, Rust toolchains              | Read-only                                                    |
| virtiofs        | VM state, `/tmp/agent-vm/`                 | Separate from the host's agent state and cargo home          |
| ssh-agent       | Signatures with your SSH key               | Never the key. Git signatures only, unless `--ssh`. Logged   |
| vsock           | Ports forwarded with `--port`, `--publish` | Only the given ports, on the loopback interfaces             |
| nix-daemon      | Builds on the host                         | As an untrusted user: no unsigned imports                    |
| Network         | The host's network (passt)                 | Not the host's loopback services                             |

## Remaining Risks

- **Writable directories lead back to the host.** The agent can change what
  you later run on the host: git hooks, `.envrc`, `build.rs`, `flake.nix`,
  scripts, build outputs. Review changes before running them.
- **Data loss** in the writable directories. Git and backups are the only
  recovery.
- **Data leaks.** The agent can send anything it can read to the internet,
  e.g. all shared directories.
- **The network is open.** The VM reaches your LAN, the tailnet, and the
  host's own services on its LAN and tailnet addresses, e.g. its sshd. With
  `--ssh`, no key in your ssh-agent may be authorized for your user on the
  host itself. Otherwise, the VM could log in to the host.
- **Forwarded ports are host services.** `--port` gives the agent a host
  service that normally only local programs reach. Services without
  authentication, e.g. an IDE's MCP server or the Docker API, give the agent
  control over them.
- **SSH as you.** The agent can sign commits and tags. With `--ssh`, it can
  also log in to hosts with your SSH key, e.g. to push. The journal shows
  every use of the SSH key.
- **The host's kernel is part of the boundary.** Nix builds run on the
  host in namespace sandboxes. A kernel bug that they can reach lets the
  agent escape. Nix builds may create user namespaces, and builds that
  require the `kvm` system feature get `/dev/kvm`.
- **Fixed-output Nix builds reach the host's loopback services.** Builds
  with a fixed output hash, e.g. downloads, run in the host's network
  namespace. The agent can use such a build to reach services that only
  listen on the host's `127.0.0.1`.
- **VMs can influence each other** through the shared agent state, cargo
  home, and `/tmp/agent-vm/`.
