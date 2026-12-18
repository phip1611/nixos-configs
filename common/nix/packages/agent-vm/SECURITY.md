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
| Persist on the host (shell rc, units, hooks)     | yes                  | no                                                |
| Delete or change files                           | all of `$HOME`       | writable shares only                              |

## Interfaces Between VM and Host

| Interface       | What the VM gets                           | Restriction                                                  |
|-----------------|--------------------------------------------|--------------------------------------------------------------|
| virtiofs        | `/nix/store`                               | Read-only                                                    |
