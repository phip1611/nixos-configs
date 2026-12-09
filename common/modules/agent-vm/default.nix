# agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM. See
# common/nix/packages/agent-vm/README.md.
#
# Installs `agent-vm` with default directories.

{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.common.agent-vm;
  # Get package from overlay. virtiofsd and the guest's kernel from
  # nixpkgs-unstable: their performance and fixes matter for the VM.
  pkg = pkgs.phip1611.packages.agent-vm.override {
    virtiofsd = pkgs.pkgsUnstable.virtiofsd;
    linuxPackages_latest = pkgs.pkgsUnstable.linuxPackages_latest;
  };

  # Adds the default directories that exist for the current user.
  wrapper = pkgs.writeShellApplication {
    name = "agent-vm";
    text = ''
      args=()
      for dir in ${lib.escapeShellArgs cfg.readOnlyDirs}; do
        if [ -d "$HOME/$dir" ]; then
          args+=(--dir-ro "$HOME/$dir")
        fi
      done
      for dir in ${lib.escapeShellArgs cfg.readWriteDirs}; do
        if [ -d "$HOME/$dir" ]; then
          args+=(--dir-rw "$HOME/$dir")
        fi
      done
      exec ${lib.getExe pkg} "''${args[@]}" "$@"
    '';
  };
in
{
  options.phip1611.common.agent-vm = {
    enable = lib.mkEnableOption "agent-vm: a coding agent in an isolated Cloud Hypervisor microVM";
    readOnlyDirs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      description = ''
        Directories relative to the user's home that every VM gets
        read-only, if they exist.
      '';
      default = [
        "dev"
        "Downloads"
      ];
    };
    readWriteDirs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      description = ''
        Directories relative to the user's home that every VM gets
        read-write, if they exist.
      '';
      default = [ ];
    };
  };

  config = lib.mkIf cfg.enable {
    phip1611.packages-overlay.enable = true;

    environment.systemPackages = [ wrapper ];
  };
}
