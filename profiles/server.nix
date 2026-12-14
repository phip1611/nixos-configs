# Server configuration.
#
# Intended for auto-update and rare active activity from myself.

{
  config,
  lib,
  pkgs,
  ...
}:

let
  username = config.phip1611.common.user-env.username;
in
{
  config = {
    assertions = [
      {
        assertion = config.users.users.${username}.openssh.authorizedKeys.keys != [ ];
        message = "Servers only allow SSH public key authentication: declare a key for ${username}.";
      }
    ];

    # Public keys only. `KbdInteractiveAuthentication` must be disabled as
    # well, as it accepts passwords via PAM.
    services.openssh.settings = {
      PasswordAuthentication = false;
      KbdInteractiveAuthentication = false;
      # Hosts add further (service) users as needed.
      AllowUsers = [ username ];
      PermitRootLogin = "no";
    };

    phip1611 = {
      common = {
        user-env = {
          # Only basics, no bloat in PATH.
          enable = true;
        };

        system = {
          enable = true;
          withAutoUpgrade = true;
          # Stability is king
          withBleedingEdgeLinux = false;
          withHardening = true;
          withSecureDns = true;
          withSwitchDiff = true;
        };
      };
      nix-binary-cache.enable = true;
      services.zsh-history-backup.enable = true;
    };

    # No kexec and no hibernation: both allow replacing the running kernel.
    security.protectKernelImage = true;

    boot.kernelParams = [
      # debugfs exposes many kernel internals with little access control and
      # is only meant for debugging. Netdata loses its memory fragmentation
      # charts, which rely on it.
      "debugfs=off"
      # Reboot 10 seconds after a kernel panic instead of hanging until
      # someone resets the host. The delay is arbitrary and leaves some time
      # to read the panic on the console. With boot counting (see
      # `auto-upgrade.nix`), a generation that panics while booting falls
      # back to the previous one without manual resets.
      "panic=10"
    ];

    boot.kernel.sysctl = {
      # BBR congestion control: higher throughput and lower latency than the
      # default (cubic), especially on long-distance or lossy links. BBR is
      # recommended to be used with the fq qdisc.
      #
      # TODO: Switch to BBRv2 (or its successor v3) once it is in mainline
      # Linux. BBRv1 ignores packet loss and ECN, so it can cause many
      # retransmissions and take an unfair share of the bandwidth from cubic
      # flows. BBRv2/v3 react to both.
      "net.core.default_qdisc" = "fq";
      "net.ipv4.tcp_congestion_control" = "bbr";
      # Also hide kernel pointers from root, which help exploiting the
      # kernel. This breaks kernel symbols in `perf`, which servers don't
      # need.
      "kernel.kptr_restrict" = 2;
    };

    # BBR congestion control, see `boot.kernel.sysctl` above.
    boot.kernelModules = [ "tcp_bbr" ];

    # Drop packets that the host wouldn't route back via the interface they
    # arrived on, such as spoofed ones. NixOS 26.11 relaxed the default to
    # "loose". Servers route symmetrically, unlike dev machines with VMs,
    # containers, and VPNs, which keep "loose".
    networking.firewall.checkReversePath = "strict";

    # Latest LTS kernel, not latest stable kernel.
    boot.kernelPackages = pkgs.linuxPackages;

    # Only wheel members can execute sudo at all, which reduces the attack
    # surface of the setuid binary for all other (service) users.
    security.sudo-rs.execWheelOnly = true;

    # Comes with a pre-configured configuration for ssh.
    services.fail2ban.enable = true;
    # Ban repeat offenders for increasingly long times.
    services.fail2ban.bantime-increment.enable = true;

    # Servers only run software from this flake, which never needs the
    # compatibility layer for unpatched binaries.
    programs.nix-ld.enable = lib.mkForce false;

    # Shrink system closure size. Don't require perl.
    programs.command-not-found.enable = false;

    # We typically have fixed interface names in server-like setups.
    # Removing NetworkManager reduces the closure size by more than one GiB.
    networking.networkmanager.enable = false;

    xdg = {
      autostart.enable = false;
      icons.enable = false;
      mime.enable = false;
      sounds.enable = false;
    };

    nix = {
      gc.dates = "Mon 03:00";
      settings = {
        # If a build drops the free space below min-free, Nix collects garbage
        # until max-free is free. Sized for my servers (~256 GiB disks).
        min-free = 16 * 1024 * 1024 * 1024; # 16 GiB
        max-free = 32 * 1024 * 1024 * 1024; # 32 GiB
        # Save some disk space.
        keep-outputs = false;
        keep-derivations = false;
        # Trusted users are root-equivalent (they can, e.g., import arbitrary
        # store paths), but without the sudo password. We still keep the
        # default trusted users (root, @wheel, and my user):
        # `build-all-configs.sh` pushes locally built, unsigned store paths
        # into the binary cache via `nix copy`, which requires a trusted user.
      };
    };
  };
}
