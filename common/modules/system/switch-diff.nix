# Prints what changes with each switch to a new system, such as with
# `nixos-rebuild switch` or `dry-activate`: the added, removed, and updated
# packages, via `dix`, and the enabled and disabled NixOS options.
#
# The options are a deliberate subset: top-level switches, such as
# `services.openssh.enable`, and all boolean options of my own modules.
# Nested switches of unused modules, such as `hardware.nvidia.gsp.enable`,
# may fail to evaluate. As Nix can't catch such errors, they would break
# the system build.

{
  config,
  lib,
  options,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.common.system;

  # Boolean options of these namespaces are listed at any depth.
  ownNamespaces = [ "phip1611" ];

  # Option paths are absolute, e.g., below `nodes.machine` in NixOS tests.
  rootLength = lib.length options.system.stateVersion.loc - 2;
  relLoc = opt: lib.drop rootLength opt.loc;

  isListed =
    opt:
    let
      loc = relLoc opt;
    in
    opt.type.name == "bool"
    && !(opt.internal or false)
    # Hidden options are, e.g., the old names of renamed options.
    && (opt.visible or true) == true
    && (
      builtins.elem (lib.head loc) ownNamespaces || (lib.length loc == 3 && lib.last loc == "enable")
    );

  enabledOptions = pkgs.writeText "enabled-options" (
    lib.pipe options [
      (lib.collect lib.isOption)
      (builtins.filter (opt: isListed opt && opt.value))
      (lib.concatMapStrings (opt: lib.showOption (relLoc opt) + "\n"))
    ]
  );
in
{
  config = lib.mkIf (cfg.enable && cfg.withSwitchDiff) {
    system.systemBuilderCommands = ''
      ln -s ${enabledOptions} $out/enabled-options
    '';

    system.activationScripts.switch-diff = {
      supportsDryActivation = true;
      text = ''
        # Doesn't exist yet during the activation at boot.
        old=$(readlink -e /run/current-system || true)
        if [[ -n $old && $old != "$systemConfig" ]]; then
          echo "Package changes:"
          ${lib.getExe pkgs.dix} --color=never diff "$old" "$systemConfig" || true
          if [[ -e $old/enabled-options ]]; then
            echo "Enabled and disabled options:"
            ${lib.getExe' pkgs.diffutils "diff"} \
              --unchanged-line-format= \
              --old-line-format='- %L' --new-line-format='+ %L' \
              "$old/enabled-options" "$systemConfig/enabled-options" || true
          fi
        fi
      '';
    };
  };
}
