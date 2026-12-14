{
  config,
  lib,
  pkgs,
  ...
}@inputs:

let
  cfg = config.phip1611.common.system;
  inherit (pkgs) pkgsUnstable;
in
{
  imports = [
    ./auto-upgrade.nix
    ./bootscreen
    ./dev-test-taps.nix
    ./docker.nix
    ./documentation.nix
    ./firmware.nix
    ./hardening.nix
    ./networking.nix
    ./nix-cfg.nix
    ./nix-path-from-flake.nix
    ./printing.nix
    ./secure-dns.nix
    ./smartd.nix
    ./switch-diff.nix
  ];

  options = {
    phip1611.common.system = {
      enable = lib.mkEnableOption "Enable the common system module";
      dev-test-taps.enable = lib.mkEnableOption "Enable tap0-tap3 for test VMs (see dev-test-taps.nix)";
      # Only server-environments should enable that.
      withAutoUpgrade = lib.mkEnableOption "Enable automatic system upgrades from this flake on GitHub";
      withBleedingEdgeLinux = lib.mkEnableOption "Enable bleeding edge Linux version and configs";
      withBootscreen = lib.mkEnableOption "Enable my cool bootscreen (background)";
      withDockerRootless = lib.mkEnableOption "Enable rootless Docker";
      withHardening = lib.mkEnableOption "Enable security hardening that doesn't hinder development";
      withSecureDns = lib.mkEnableOption "Enable secure DNS (DNSSec, DoH)";
      withSwitchDiff = lib.mkEnableOption "Print changed packages and enabled options on each system switch";
      # CPU side channels can be exploited by any local, unprivileged code.
      withoutCpuMitigations = lib.mkEnableOption "Disable CPU vulnerability mitigations for more performance";
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        # Prevent frequent "/boot volume full" errors. Limit this to a sane small
        # number. Something small is sufficient due to my extensive git versioning.
        boot.loader.grub.configurationLimit = 7;
        boot.loader.systemd-boot.configurationLimit = 7;

        # Don't accumulate crap.
        boot.tmp.cleanOnBoot = true;

        # I use german QWERTZ layout everywhere.
        console.keyMap = "de";

        # Common system-wide shell alias. This will end up in the generated
        # "${shell}rc"-files in the Nix store.
        environment.shellAliases = {
          list-generations = "nixos-rebuild list-generations";
        };

        environment.systemPackages = [
          pkgsUnstable.micro
        ];

        environment.variables = {
          # TUI editor for git, "virsh edit", and other stuff.
          EDITOR = "micro";
          VISUAL = "micro";
        };

        # Always make the source of the flake from that the system was build
        # locally available. This is especially useful if I do remote
        # deployments, mess something up, and need to apply the changes directly
        # on the system to get it back online.
        environment.etc.nixos-current-system-flake-src.source = inputs.self;

        # When unpatched dynamically linked programs are executed, they fail with
        # file not found. Usually, the file "/lib64/ld-linux-x86-x64.so.2" is not
        # found. This NixOS package adds a compatibility layer for that case.
        #
        # if true: Sets the NIX_LD and NIX_LD_LIBRARY_PATH env variables and adds
        # "programs.nix-ld.libraries" to environment.systemPackages.
        #
        # Caution: For reproducibility and less global state, it would be much
        # better to set the env var NIX_LD_LIBRARY_PATH only for specific bins, such
        # as through a nix shell.
        programs.nix-ld.enable = true;

        # Creates users and groups with a small Rust program in a systemd
        # service instead of the Perl activation script.
        services.userborn.enable = true;

        # Memory-safe sudo (and su) with a smaller, audited code base.
        security.sudo-rs.enable = true;
        # Set sudo password timeout to 30 min instead of 15 min.
        security.sudo-rs.extraConfig = ''
          Defaults        timestamp_timeout=30
        '';

        # Don't accumulate crap: Max 250mb or max 14 day old
        services.journald.settings.Journal = {
          SystemMaxUse = "250M";
          SystemMaxFileSize = "50M";
          MaxRetentionSec = "14day";
        };

        # zRam-based swap offers very responsive swapping when the memory usage
        # is high. It still makes sense to provide multiple GB of traditional
        # swap files/partitions.
        #
        # Size the zRam swap device to 50% of RAM, capped at 16 GiB. This does
        # not reserve the full amount immediately; actual RAM use depends on how
        # much is swapped into zRam and how well it compresses.
        zramSwap = {
          enable = true;
          algorithm = "zstd";
          memoryPercent = lib.mkDefault 50;
          # Ensure that never more than `min(16 GiB, 50%)` are used by ZRAM so
          # that machines with much RAM (32 GiB plus) primarily use RAM as is.
          memoryMax = 16 * 1024 * 1024 * 1024;
          # Should be higher than everything in `swapDevices.*.priority`.
          # Range: 0..32767
          priority = 100;
        };
      }
      # Use latest stable kernel.
      (lib.mkIf cfg.withBleedingEdgeLinux {
        # To reset to default, set to `lib.mkForce pkgs.linuxPackages`.
        boot.kernelPackages = pkgsUnstable.linuxPackages_latest;
      })
      (lib.mkIf cfg.withoutCpuMitigations {
        # Living on the edge. 2-5% faster compilation times.
        boot.kernelParams = [ "mitigations=off" ];
      })
    ]
  );
}
