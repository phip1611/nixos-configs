# Shows whether the running NixOS system is up to date with its flake: in
# the terminal via `nixos-update-status` and in GNOME as a quick settings
# indicator.
#
# The module embeds the flake's revision and NAR hash into each system
# generation. With that, the CLI can tell whether a remote branch or a local
# checkout contains changes that the running system doesn't have yet.

{
  config,
  lib,
  pkgs,
  ...
}@args:

let
  cfg = config.phip1611.nixos-update-status;
  pkg = pkgs.phip1611.packages.nixos-update-status.override {
    # Ensure this runs with the system's Nix toolchain.
    nix = config.nix.package;
  };
  gnomeEnabled = with config.services; displayManager.gdm.enable && desktopManager.gnome.enable;

  # Only plain values: referencing the flake's `outPath` would add the
  # whole flake source to the system closure.
  sourceInfo = flake: {
    rev = flake.rev or null;
    dirtyRev = flake.dirtyRev or null;
    lastModified = flake.lastModified or null;
    narHash = flake.narHash or null;
  };
  # The direct inputs from the lock file. Accessing `cfg.flake.inputs.*`
  # instead would fetch and evaluate every input, including ones unused by
  # this host.
  lockedInputs =
    let
      lockFile = "${cfg.flake}/flake.lock";
      lock = builtins.fromJSON (builtins.unsafeDiscardStringContext (builtins.readFile lockFile));
      root = lock.nodes.${lock.root};
    in
    lib.optionalAttrs (cfg.flake ? outPath && builtins.pathExists lockFile) (
      lib.mapAttrs (_name: node: sourceInfo lock.nodes.${node}.locked) (
        # Lists are `follows` of other inputs.
        lib.filterAttrs (_name: builtins.isString) (root.inputs or { })
      )
    );
  buildInfo = sourceInfo cfg.flake // {
    inputs = lockedInputs;
  };
in
{
  options.phip1611.nixos-update-status = {
    enable = lib.mkEnableOption "the nixos-update-status CLI and GNOME Shell extension";
    flake = lib.mkOption {
      type = lib.types.nullOr lib.types.raw;
      # Available when the flake passes its inputs as `specialArgs`, either
      # directly or as `inputs`.
      default = args.self or args.inputs.self or null;
      defaultText = lib.literalExpression "self";
      description = ''
        The flake the system is built from. Its revision and NAR hash are
        embedded into the system.
      '';
    };
    remoteFlake = lib.mkOption {
      type = lib.types.nullOr lib.types.singleLineStr;
      default = null;
      example = "github:phip1611/nixos-configs?ref=nixos-26.11";
      description = ''
        Flake reference of the branch the system follows. Updates are
        available when it has commits that the running system doesn't
        have.
      '';
    };
    localFlake = {
      path = lib.mkOption {
        type = lib.types.nullOr lib.types.singleLineStr;
        default = null;
        example = "/home/phip1611/dev/nixos-configs";
        description = ''
          Local git checkout of the flake. Shows whether its working tree
          is applied to the running system, and its branches with their
          upstream counterparts.
        '';
      };
      fetch = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Periodically run `git fetch --all` in the local checkout, so that
          the upstream state of its branches is current. This only updates
          remote-tracking branches.
        '';
      };
    };
    nixosConfiguration = lib.mkOption {
      type = lib.types.singleLineStr;
      default = config.networking.hostName;
      defaultText = lib.literalExpression "config.networking.hostName";
      description = "Name of this system in `nixosConfigurations` of the flake.";
    };
    refreshIntervalMinutes = lib.mkOption {
      type = lib.types.ints.positive;
      default = 30;
      description = "Minimum time between two network checks.";
    };
    onlyUnmetered = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Skip automatic network checks on metered connections.";
    };
    gnome = {
      enable = lib.mkOption {
        type = lib.types.bool;
        default = gnomeEnabled;
        defaultText = lib.literalExpression "GDM and GNOME are enabled";
        description = ''
          Install the GNOME Shell extension. Enable it once with
          `gnome-extensions enable ${pkg.gnomeExtension.extensionUuid}`.
        '';
      };
      panelIcon = lib.mkOption {
        type = lib.types.enum [
          "always"
          "attention"
        ];
        default = "always";
        description = ''
          Whether the top bar icon is always visible or only when something
          needs attention, such as an available update.
        '';
      };
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ pkg ] ++ lib.optional cfg.gnome.enable pkg.gnomeExtension;

    environment.etc."nixos-update-status/config.json".text = builtins.toJSON {
      inherit (cfg)
        nixosConfiguration
        onlyUnmetered
        refreshIntervalMinutes
        remoteFlake
        ;
      inherit (cfg.gnome) panelIcon;
      localFlake = lib.mapNullable (path: {
        inherit path;
        inherit (cfg.localFlake) fetch;
      }) cfg.localFlake.path;
    };

    environment.etc."nixos-update-status/build-info.json" = lib.mkIf (cfg.flake != null) {
      text = builtins.toJSON buildInfo;
    };

    system.configurationRevision = lib.mkIf (cfg.flake != null) (
      lib.mkDefault (cfg.flake.rev or cfg.flake.dirtyRev or null)
    );
  };
}
