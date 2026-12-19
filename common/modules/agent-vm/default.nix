# agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM. See
# common/nix/packages/agent-vm/README.md.
#
# Installs a command with default directories for each enabled agent
# (`claude-vm`, `codex-vm`, `opencode-vm`), the agents themselves from
# nixpkgs-unstable, and the nix-daemon proxy that lets VMs build as an
# untrusted user.

{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.common.agent-vm;
  # Get package from overlay. virtiofsd from nixpkgs-unstable: its
  # performance and fixes matter for the VM's file access.
  pkg = pkgs.phip1611.packages.agent-vm.override {
    virtiofsd = pkgs.pkgsUnstable.virtiofsd;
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

  # The packages of the agents. The VM uses the host's tools, so installing
  # them on the host makes them available in the VM.
  agents = {
    claude = pkgs.pkgsUnstable.claude-code;
    codex = pkgs.pkgsUnstable.codex;
    opencode = pkgs.pkgsUnstable.opencode;
  };
  enabledAgents = lib.filterAttrs (agent: _: cfg.${agent}.enable) agents;
  agentWrapper =
    agent:
    pkgs.writeShellApplication {
      name = "${agent}-vm";
      text = ''
        exec ${lib.getExe wrapper} --agent ${agent} "$@"
      '';
    };
in
{
  options.phip1611.common.agent-vm = {
    enable = lib.mkEnableOption "agent-vm: coding agents in an isolated Cloud Hypervisor microVM";
    claude.enable = lib.mkEnableOption "`claude-vm`: Claude Code in agent-vm" // {
      default = true;
    };
    codex.enable = lib.mkEnableOption "`codex-vm`: Codex in agent-vm";
    opencode.enable = lib.mkEnableOption "`opencode-vm`: opencode in agent-vm";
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
    userfaultfd = lib.mkOption {
      type = lib.types.bool;
      description = ''
        Allow userfaultfd for unprivileged processes, e.g. for Cloud
        Hypervisor's on-demand snapshot restore via `host-vm`. This applies
        to the whole host. It makes it easier to exploit races in the
        kernel.
      '';
      default = true;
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

    boot.kernel.sysctl."vm.unprivileged_userfaultfd" = lib.mkIf cfg.userfaultfd 1;

    # Transparent huge pages for memory that asks for them (madvise), also
    # if it is shared: Cloud Hypervisor asks for them, and VM memory must be
    # shared for virtiofs. Measured: Rust builds 10 % and fsync-heavy writes
    # 40 % faster. Unlike reserved huge pages, nothing is pinned, and freed
    # guest memory still goes back to the host.
    systemd.tmpfiles.settings.agent-vm."/sys/kernel/mm/transparent_hugepage/shmem_enabled".w.argument =
      "advise";

    # Only the agent commands: they call `agent-vm` via the wrapper.
    environment.systemPackages =
      lib.attrValues enabledAgents ++ map agentWrapper (lib.attrNames enabledAgents);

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
