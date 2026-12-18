# agent-vm: Security and Threat Model

`agent-vm` is mainly file system isolation: it protects the files and secrets
on your host from an agent that misbehaves or is manipulated. The agent can read
everything you share with it and change what you share writable.

## Attacker

The agent inside the VM, e.g. after a prompt injection from a web page, a
downloaded file, or repository content. It controls the whole guest,
including root.

Out of scope: an already compromised host, the agents' services, and bugs in
KVM, Cloud Hypervisor, or virtiofsd. They form the isolation boundary.

## Threat Model

What a manipulated agent can do, compared to the same agent on the host:

| Threat                                           | Agent on the host    | `agent-vm`                                        |
|--------------------------------------------------|----------------------|---------------------------------------------------|
| Read keys, keyrings, browser data, mail          | yes                  | no                                                |
| Run programs on the host                         | yes                  | no                                                |
| Keylogging, clipboard, desktop D-Bus             | yes                  | no                                                |
| Persist on the host (shell rc, units, hooks)     | yes                  | only via the project, see below                   |
| Delete or change files                           | all of `$HOME`       | writable shares only                              |

## Interfaces Between VM and Host

| Interface       | What the VM gets                           | Restriction                                                  |
|-----------------|--------------------------------------------|--------------------------------------------------------------|
| virtiofs        | Shared directories                         | Read-only or read-write as chosen. Never secrets             |
| virtiofs        | `/nix/store`, Rust toolchains              | Read-only                                                    |
| virtiofs        | VM state, `/tmp/agent-vm/`                 | Separate from the host's agent state and cargo home          |

## Remaining Risks

- **Writable directories lead back to the host.** The agent can change what
  you later run on the host: git hooks, `.envrc`, `build.rs`, `flake.nix`,
  scripts, build outputs. Review changes before running them. It can also
  widen later VMs: if it creates a `.git` in a directory shared with
  `--dir-rw`, later starts in subdirectories without their own repository
  share that whole directory read-write, even without `--dir-rw`.
- **Data loss** in the writable directories. Git and backups are the only
  recovery.
- **VMs can influence each other** through the shared agent state, cargo
  home, and `/tmp/agent-vm/`.
