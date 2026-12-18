# Shows whether the running NixOS system is up to date with its flake: in
# GNOME as a quick settings indicator, and in the terminal via
# `nixos-update-status`, the backend of the indicator. Without GNOME, the
# module does nothing.
#
# It needs `system.configurationRevision` to be the flake's revision, e.g.,
# `self.rev or self.dirtyRev or null`. With that, the CLI can tell whether a
# local checkout has commits that the running system doesn't have yet.

{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.nixos-update-status;
  pkg = pkgs.phip1611.packages.nixos-update-status.override {
    # Ensure this runs with the system's Nix toolchain.
    nix = config.nix.package;
  };
in
{
  options.phip1611.nixos-update-status = {
    enable = lib.mkEnableOption "the nixos-update-status GNOME Shell extension and CLI, if GNOME is enabled";
    localFlake = lib.mkOption {
      type = lib.types.nullOr lib.types.singleLineStr;
      default = "~/nixos-configs";
      example = "~/dev/nixos-configs";
      description = ''
        Local git checkout of the flake. Shows whether it has uncommitted
        changes, whether its current branch is behind its upstream, and
        whether its commits are applied to the system. `~` is the home
        directory of the user running the CLI.
      '';
    };
  };

  config = lib.mkIf (cfg.enable && config.services.desktopManager.gnome.enable) {
    environment.systemPackages = [
      pkg
      pkg.gnomeExtension
    ];

    # Enables the GNOME Shell extension once per user, at the first login
    # after its installation, so that disabling it in the Extensions app
    # sticks.
    systemd.user.services.nixos-update-status-enable-extension = {
      description = "Enable the GNOME Shell extension of nixos-update-status once";
      wantedBy = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      # Not for the login screen of GDM, which runs as a system user.
      unitConfig.ConditionUser = "!@system";
      serviceConfig.Type = "oneshot";
      script = ''
        marker=''${XDG_STATE_HOME:-$HOME/.local/state}/nixos-update-status/extension-enabled
        if [ ! -e "$marker" ]; then
          ${lib.getExe' pkgs.gnome-shell "gnome-extensions"} enable ${pkg.gnomeExtension.extensionUuid}
          mkdir -p "$(dirname "$marker")"
          touch "$marker"
        fi
      '';
    };

    environment.etc."nixos-update-status/config.json".text = builtins.toJSON {
      inherit (cfg) localFlake;
    };
  };
}
