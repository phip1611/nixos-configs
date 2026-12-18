# agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM. See
# common/nix/packages/agent-vm/README.md.
#
# Installs `agent-vm` with default directories, and the nix-daemon proxy
# that lets VMs build as an untrusted user.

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

  # Must match `NIX_DAEMON_SOCKET` in the package.
  nixDaemonSocket = "/run/agent-vm/nix-daemon.socket";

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

    # Transparent huge pages for memory that asks for them (madvise), also
    # if it is shared: Cloud Hypervisor asks for them, and VM memory must be
    # shared for virtiofs. Measured: Rust builds 10 % and fsync-heavy writes
    # 40 % faster. Unlike reserved huge pages, nothing is pinned, and freed
    # guest memory still goes back to the host.
    systemd.tmpfiles.settings.agent-vm."/sys/kernel/mm/transparent_hugepage/shmem_enabled".w.argument =
      "advise";

    environment.systemPackages = [ wrapper ];

    # VMs talk to the host's nix-daemon through this proxy. It connects as a
    # dynamic user, which is not in `trusted-users`. A trusted user could,
    # e.g., import unsigned store paths, and thereby change what the host
    # runs.
    systemd.sockets.agent-vm-nix-daemon = {
      description = "nix-daemon proxy for agent-vm";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        ListenStream = nixDaemonSocket;
        # Like the nix-daemon socket itself.
        SocketMode = "0666";
      };
    };
    systemd.services.agent-vm-nix-daemon = {
      description = "nix-daemon proxy for agent-vm";
      requires = [ "nix-daemon.socket" ];
      after = [ "nix-daemon.socket" ];
      serviceConfig = {
        ExecStart = "${config.systemd.package}/lib/systemd/systemd-socket-proxyd /nix/var/nix/daemon-socket/socket";
        DynamicUser = true;
        PrivateNetwork = true;
      };
    };
  };
}
