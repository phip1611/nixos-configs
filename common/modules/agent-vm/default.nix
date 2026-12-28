# agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM. See
# common/nix/packages/agent-vm/README.md.
#
# Installs a command with default directories for each enabled agent
# (`claude-vm`, `codex-vm`), the agents themselves from
# nixpkgs-unstable, and the nix-daemon proxy that lets VMs build as an
# untrusted user with `--nix`.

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

  # Must match `NIX_DAEMON_PROXY` in the package.
  nixDaemonSocket = "/run/agent-vm/nix-daemon.socket";

  # Adds the default directories that exist for the current user.
  wrapper = pkgs.writeShellApplication {
    name = "agent-vm";
    text = ''
      args=()
      # Adds the existing dirs `$2...` with flag `$1`, relative to the home
      # unless absolute.
      add_dirs() {
        local flag=$1 dir
        shift
        for dir in "$@"; do
          [[ $dir == /* ]] || dir=$HOME/$dir
          if [ -d "$dir" ]; then
            args+=("$flag" "$dir")
          fi
        done
      }
      add_dirs --dir-ro ${lib.escapeShellArgs cfg.readOnlyDirs}
      add_dirs --dir-rw ${lib.escapeShellArgs cfg.readWriteDirs}
      exec ${lib.getExe pkg} "''${args[@]}" "$@"
    '';
  };

  # The packages of the agents. The VM uses the host's tools, so installing
  # them on the host makes them available in the VM.
  agents = {
    claude = pkgs.pkgsUnstable.claude-code;
    codex = pkgs.pkgsUnstable.codex;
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
    claude.enable = lib.mkEnableOption "`claude-vm`: Claude Code in agent-vm";
    codex.enable = lib.mkEnableOption "`codex-vm`: Codex in agent-vm";
    readOnlyDirs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      description = ''
        Directories that every VM gets read-only, if they exist. Relative
        paths are relative to the user's home.
      '';
      default = [
        "dev"
        "Downloads"
      ]
      # Test files for Cloud Hypervisor's integration tests. `or`: the
      # bootitems module may not be imported.
      ++ lib.optional (config.phip1611.bootitems.enable or false) "/etc/bootitems";
      defaultText = lib.literalExpression ''
        [ "dev" "Downloads" ]
        ++ lib.optional config.phip1611.bootitems.enable "/etc/bootitems"
      '';
    };
    readWriteDirs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      description = ''
        Directories that every VM gets read-write, if they exist. Relative
        paths are relative to the user's home.
      '';
      default = [
        # Test files for Cloud Hypervisor's integration tests, which they
        # download and update.
        "workloads"
      ];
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

    # Only the agent commands: they call `agent-vm` via the wrapper.
    environment.systemPackages =
      lib.attrValues enabledAgents ++ map agentWrapper (lib.attrNames enabledAgents);

    # VMs started with `--nix` talk to the host's nix-daemon through this
    # proxy. It connects as a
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
