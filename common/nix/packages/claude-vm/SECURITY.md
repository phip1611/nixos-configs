# claude-vm: Security and Threat Model

`claude-vm` protects the files and secrets on your host from an agent that
misbehaves or is manipulated. It does not protect what you share with it, and
it hardly restricts the network.

## Attacker

The agent inside the VM, e.g. after a prompt injection from a web page, a
downloaded file, or repository content. It controls the whole guest,
including root.

Out of scope: an already compromised host, Anthropic's services, and bugs in
KVM, Cloud Hypervisor, virtiofsd, or passt. They form the isolation boundary.

## Threat Model

What a manipulated agent can do, compared to `claude` on the host:

| Threat                                           | `claude` on the host | `claude-vm`                                       |
|--------------------------------------------------|----------------------|---------------------------------------------------|
| Read keys, keyrings, browser data, mail          | yes                  | no                                                |
| Steal the private SSH key                        | yes                  | no: signatures only, each logged                  |
| Become root via Nix `trusted-users`              | yes                  | no: untrusted nix-daemon proxy                    |
| Keylogging, clipboard, desktop D-Bus             | yes                  | no                                                |
| Persist on the host (shell rc, units, hooks)     | yes                  | only via the project, see below                   |
| Delete or change files                           | all of `$HOME`       | writable shares only                              |
| Leak files to the internet                       | all of `$HOME`       | all shares                                        |
| Log in to servers, push to GitHub as you         | yes                  | yes, SSH key use is logged                        |
| Reach the LAN, the tailnet, host services        | yes                  | yes, except the host's loopback services          |

## Interfaces Between VM and Host

| Interface       | What the VM gets                           | Restriction                                                  |
|-----------------|--------------------------------------------|--------------------------------------------------------------|
| virtiofs        | Shared directories                         | Read-only or read-write as chosen. Never secrets             |
| virtiofs        | `/nix/store`, Rust toolchains              | Read-only                                                    |
| virtiofs        | VM state, `/tmp/claude-vm/`                | Separate from the host's Claude state and cargo home         |
| virtiofs        | Claude settings, sessions of the cwd       | Read-only. The guest copies them into its state              |
| ssh-agent       | Signatures with your SSH key               | Never the key. Can't add, remove, or lock keys. Logged       |
| nix-daemon      | Builds on the host                         | As an untrusted user: no unsigned imports                    |
| Network         | The host's network (passt)                 | Not the host's loopback services                             |
| `gh`            | A dedicated GitHub token                   | Not your host login. Revocable on its own                    |

## Remaining Risks

- **Writable directories lead back to the host.** The agent can change what
  you later run on the host: git hooks, `.envrc`, `build.rs`, `flake.nix`,
  scripts, build outputs. Review changes before running them.
- **Data loss** in the writable directories. Git and backups are the only
  recovery.
- **Data leaks.** The agent can send anything it can read to the internet:
  all shared directories, imported session transcripts, the GitHub token,
  and the VM's Claude login.
- **The network is open.** The VM reaches your LAN, the tailnet, and the
  host's own services on its LAN and tailnet addresses, e.g. its sshd. So no
  key in your ssh-agent may be authorized for your user on the host itself.
  Otherwise, the VM could log in to the host.
- **SSH and GitHub as you.** The agent can log in to hosts, push, and sign
  commits. The journal shows every use of the SSH key, but not of the GitHub
  token.
- **VMs can influence each other** through the shared Claude state, cargo
  home, and `/tmp/claude-vm/`.
