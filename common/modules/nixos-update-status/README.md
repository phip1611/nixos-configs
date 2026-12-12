# nixos-update-status

Shows whether the running NixOS system is up to date with the flake it is
built from, as a GNOME quick settings indicator and as a CLI.

It answers these questions:

- Does the remote branch of my flake have commits that my system doesn't
  have? Which ones?
- Is my local checkout applied to the running system? Does it have
  uncommitted changes or untracked `.nix` files that Nix doesn't see?
- How do the branches of my local checkout relate to their upstream
  counterparts?
- Which packages changed with the last update, in an "old -> new" style?
  Which ones would change with the pending update?
- Does the running system need a reboot, e.g., for a new kernel?

## Usage

```nix
phip1611.nixos-update-status = {
  enable = true;
  remoteFlake = "github:phip1611/nixos-configs?ref=nixos-26.11";
  localFlake.path = "/home/phip1611/dev/nixos-configs";
};
```

The module embeds the flake's revision and NAR hash, and the revisions of
its direct inputs from `flake.lock`, into each system generation. For that,
it needs the flake as `self` or `inputs.self` in `specialArgs`, or via the
`flake` option. As a consequence, each commit of the flake results in a new
system generation, as with `system.configurationRevision`.

The GNOME Shell extension is installed when GNOME is enabled. Enable it once
per user:

```shell
$ gnome-extensions enable nixos-update-status@phip1611.dev
```

In a terminal, run `nixos-update-status`. See `--help` for all commands,
such as `nixos-update-status diff` for the changes of the last update, or
`nixos-update-status preview` to build the pending update and show its
changes before switching. Package changes are ordered by relevance: core
packages (kernel, systemd, glibc, Nix, ...) first, then explicitly installed
ones, then major updates and downgrades of dependencies.

The GNOME extension runs previews in the transient systemd user unit
`nixos-update-status-preview`, so they survive a locked screen. Follow the
build with `tail -f ~/.cache/nixos-update-status/preview.log`.

## Network Access

Apart from preview builds, only `--refresh` accesses the network: it looks
up the latest revision of the remote flake and runs `git fetch --all` in the
local checkout (unless `localFlake.fetch = false`). With `--refresh=auto`,
which the GNOME extension uses, this happens at most every
`refreshIntervalMinutes` and, by default, only on unmetered connections.
Everything else only reads local state. Results are cached in
`~/.cache/nixos-update-status`.
