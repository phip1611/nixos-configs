# nixos-update-status

Shows whether the running NixOS system is up to date with the flake it is
built from, as a GNOME quick settings indicator and as a CLI.

It answers these questions:

- Does my local checkout of the flake have uncommitted changes?
- Does the default branch on `origin` have commits that my local branch
  doesn't have? Which ones?
- Does my checkout have commits that the running system doesn't have?
- Which packages and options changed with the last update?
- Does the running system need a reboot, e.g., for a new kernel?

## Usage

```nix
phip1611.nixos-update-status.enable = true;
```

`localFlake` is the local checkout of the flake. It defaults to
`~/nixos-configs`. A path without a git checkout is no error.

To know which commit the running system was built from, it needs
`system.configurationRevision` to be the revision of the flake, e.g., in
`flake.nix`:

```nix
system.configurationRevision = self.rev or self.dirtyRev or null;
```

The module installs the GNOME Shell extension and the CLI if GNOME is
enabled, and does nothing otherwise. The extension is enabled once per
user, at the first login after its installation. If you disable it in the
Extensions app, it stays disabled.

In a terminal, run `nixos-update-status`. See `--help` for all commands,
such as `nixos-update-status diff` for the changes of the last update.
Package changes are shown as [dix][dix] prints them. The enabled and
disabled options need `phip1611.common.system.withSwitchDiff`, which writes
them into each system generation.

## Updating

`nixos-update-status update` pulls the current branch of the checkout, as
`git pull` is configured, and builds its committed HEAD as the next boot
entry. With `--switch`, it also switches to it right away. Uncommitted
changes are not part of the build. If pulling fails, e.g., due to a
conflict, the checkout stays unchanged and nothing is built. The GNOME
menu runs this in GNOME Console.

## Network Access

Only `--refresh` and `update` access the network: they run `git fetch
origin` in the local checkout, and `update` also pulls. A fetch only
updates remote-tracking branches, and `origin/HEAD` follows the default
branch of the remote. With `--refresh=auto`, which the GNOME extension
uses, this happens at most every 15 minutes and only on unmetered
connections. Everything else only reads local state. Results are cached in
`~/.cache/nixos-update-status`.

[dix]: https://github.com/manic-systems/dix
