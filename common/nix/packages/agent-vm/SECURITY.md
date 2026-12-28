# agent-vm: Security and Threat Model

`agent-vm` is mainly file system isolation: it protects the files and secrets
on your host from an agent that misbehaves or is manipulated. The agent can read
everything you share with it and change what you share writable.

Most other things stay available to the agent, as on the host: the network,
GitHub with your `gh` login, Git signatures with your SSH key, and, with
`--nix`, Nix builds.
The exceptions are the private SSH key itself, SSH logins as other users than
`git` without `--ssh-hosts`, and the host's loopback services.

## Attacker

The agent inside the VM, e.g. after a prompt injection from a web page, a
downloaded file, or repository content. It controls the whole guest,
including root.

Out of scope: an already compromised host, the agents' services, and bugs in
KVM, Cloud Hypervisor, virtiofsd, or passt. They form the isolation boundary.
With `--nix`, the host's nix-daemon, its build sandbox, and the host's
kernel become part of it, see below.
Nested virtualization is on, so the guest also reaches KVM's emulation of
virtualization instructions.

## Threat Model

What a manipulated agent can do, compared to the same agent on the host:

| Threat                                           | Agent on the host    | `agent-vm`                                        |
|--------------------------------------------------|----------------------|---------------------------------------------------|
| Read keys, keyrings, browser data, mail          | yes                  | no                                                |
| Steal the private SSH key                        | yes                  | no: signatures only, each logged                  |
| Become root via Nix `trusted-users`              | yes                  | no: always untrusted                              |
| Run programs on the host                         | yes                  | only with `--nix`: sandboxed Nix builds           |
| Keylogging, desktop D-Bus                        | yes                  | no                                                |
| Read the clipboard                               | yes                  | only images, each logged                          |
| Persist on the host (shell rc, units, hooks)     | yes                  | only via the project, see below                   |
| Delete or change files                           | all of `$HOME`       | writable shares only                              |
| Leak files to the internet                       | all of `$HOME`       | all shares                                        |
| Log in to servers as you                         | yes                  | as `git`, else `--ssh-hosts`. Logged              |
| Push to GitHub as you                            | yes                  | yes, via SSH or with the GitHub token             |
| Reach the LAN, the tailnet, host services        | yes                  | yes, except the host's loopback services          |
| Reach the host's loopback services               | yes                  | only with `--nix`: fixed-output Nix builds        |

## Interfaces Between VM and Host

| Interface       | What the VM gets                           | Restriction                                                  |
|-----------------|--------------------------------------------|--------------------------------------------------------------|
| virtiofs        | Shared directories                         | Read-only or read-write as chosen. Never secrets             |
| virtiofs        | `/nix/store`, Rust toolchains              | Read-only                                                    |
| virtiofs        | VM state, `/tmp/agent-vm/`                 | Separate from the host's agent state and cargo home          |
| virtiofs        | The agents' settings, skills, cwd sessions | Read-only. The guest copies them into its state              |
| virtio-blk      | An empty scratch disk: Docker, `/var/tmp`  | New for each VM: a deleted file in `~/.cache/agent-vm/`      |
| ssh-agent       | Signatures with your SSH key               | Never the key. Git only, unless `--ssh-hosts`. Logged        |
| nix-daemon      | Builds on the host                         | Only with `--nix`, as an untrusted user: no unsigned imports |
| Clipboard       | Images in the host's clipboard             | Never text. Off with `--no-clipboard`. Logged                |
| Network         | The host's network (passt)                 | Not the host's loopback services                             |
| `gh`            | The `gh` login's token, or a dedicated one | All rights of the token. Not the rest of `~/.config/gh`      |

## Remaining Risks

- **Writable directories lead back to the host.** The agent can change what
  you later run on the host: git hooks, `.envrc`, `build.rs`, `flake.nix`,
  scripts, build outputs, and the agents' project settings and instructions
  (`.claude/`, `.codex/`, `CLAUDE.md`, `AGENTS.md`). Review changes before
  running them. It can also
  widen later VMs: if it creates a `.git` in a directory shared with
  `--dir-rw`, later starts in subdirectories without their own repository
  share that whole directory read-write, even without `--dir-rw`.
- **Data loss** in the writable directories. Git and backups are the only
  recovery.
- **Data leaks.** The agent can send anything it can read to the internet:
  all shared directories, imported session transcripts, the GitHub token,
  and the agents' logins in the VM.
- **The network is open.** The VM reaches your LAN, the tailnet, and the
  host's own services on its LAN and tailnet addresses, e.g. its sshd. No
  key in your ssh-agent may be authorized for a `git` user with a normal
  shell, e.g. on your own servers. With `--ssh-hosts`, this applies to your
  user on the host itself, too. Otherwise, the VM could log in there.
- **SSH and GitHub as you.** The agent can sign commits and tags, and push
  via SSH or with the GitHub token. With `--ssh-hosts`, it can also log in
  to hosts as other users than `git`. The journal shows every use of the SSH
  key, but not of the GitHub token.
- **The GitHub token is your `gh` login's by default.** The agent has all
  its rights. If it has the scope `admin:public_key`, e.g. after uploading an
  SSH key with `gh auth login`, the agent can add its own SSH key to your
  account, which stays valid after you revoke the token. Revoking the token
  also logs out `gh` on the host. A dedicated token in
  `~/.config/agent-vm/gh-token` limits this.
- **`--nix` extends the trusted base.** With it, the guest can use the
  host's Nix build sandbox: it sends any derivation to the host's
  nix-daemon, which runs as root, and the daemon builds it on the host in a
  namespace sandbox. A bug in the nix-daemon, in the build sandbox, or in a
  part of the host's kernel that builds can reach lets the agent escape.
  This weakens the isolation compared to the VM alone, whose boundary is
  KVM and Cloud Hypervisor. Nix builds may create user namespaces, and
  builds that require the `kvm` system feature get `/dev/kvm`. Without
  `--nix`, the VM has no Nix.
- **Fixed-output Nix builds reach the host's loopback services.** With
  `--nix`, builds with a fixed output hash, e.g. downloads, run in the
  host's network namespace. The agent can use such a build to reach
  services that only listen on the host's `127.0.0.1`. The common system
  module's hardening blocks this with an nftables rule, see
  `common/modules/system/hardening.nix`.
- **VMs can influence each other** through the shared agent state, cargo
  home, and `/tmp/agent-vm/`.
