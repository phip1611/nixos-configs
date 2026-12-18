# NixOS configuration of the agent-vm guest.
#
# The guest has no disk: the root file system is a tmpfs, and /nix/store comes
# read-only from the host via virtiofs. Everything session-specific (user,
# shared directories, host profile paths) is read at boot from the "config"
# share that the host prepares for each VM. Thus, one guest closure serves all
# users and sessions.
{
  agentVm,
  lib,
  pkgs,
  modulesPath,
  ...
}:

let
  configDir = "/run/agent-vm/config";

  # vsock ports of host services. Must match `src/ports.rs`.
  ports = {
    nixDaemon = 1025;
    sshAgent = 1026;
    forwardIntoGuest = 65536;
    forwardOutOfGuest = 131072;
  };

  # Forwards a guest Unix socket to a host vsock port.
  mkSocketForward = description: path: port: {
    inherit description;
    unitConfig.DefaultDependencies = false;
    after = [ "agent-vm-setup.service" ];
    requires = [ "agent-vm-setup.service" ];
    wantedBy = [ "multi-user.target" ];
    serviceConfig = {
      ExecStartPre = "${pkgs.coreutils}/bin/mkdir -p ${dirOf path}";
      ExecStart = "${lib.getExe pkgs.socat} UNIX-LISTEN:${path},fork,mode=0666 VSOCK-CONNECT:2:${toString port}";
      Restart = "always";
    };
  };

  # The guest side of one port forward. The instance is `<direction>-<port>`,
  # see `src/forward.rs`.
  portForward = pkgs.writeShellApplication {
    name = "agent-vm-port";
    runtimeInputs = [ pkgs.socat ];
    text = ''
      direction=''${1%-*}
      port=''${1#*-}
      case $direction in
      into)
        exec socat TCP-LISTEN:"$port",bind=127.0.0.1,fork,reuseaddr \
          VSOCK-CONNECT:2:$((${toString ports.forwardIntoGuest} + port))
        ;;
      out)
        exec socat VSOCK-LISTEN:$((${toString ports.forwardOutOfGuest} + port)),fork \
          TCP:127.0.0.1:"$port"
        ;;
      esac
      echo "unknown direction: $direction" >&2
      exit 1
    '';
  };

  setupScript = pkgs.writeShellApplication {
    name = "agent-vm-setup";
    runtimeInputs = with pkgs; [
      bash
      coreutils
      diffutils
      getent
      findutils
      systemd
      util-linux
    ];
    text = builtins.readFile ./guest-setup.sh;
  };
in
{
  imports = [ (modulesPath + "/profiles/minimal.nix") ];

  # The guest's system state lives on a tmpfs and is gone after each run.
  # Thus, there is nothing to migrate, and stateVersion can follow the
  # release.
  system.stateVersion = lib.trivial.release;

  # Direct kernel boot: the host passes kernel, initrd, and init.
  boot.loader.grub.enable = false;
  boot.initrd.includeDefaultModules = false;
  # Measured: boots about 0.1 s faster than with zstd.
  boot.initrd.compressor = "cat";
  boot.initrd.availableKernelModules = [ "virtio_pci" ];
  boot.initrd.kernelModules = [ "virtiofs" ];
  boot.kernelModules = [
    "virtio_balloon"
    "vmw_vsock_virtio_transport"
    # For /dev/kvm (nested virtualization). Only the one for the host's CPU
    # vendor loads.
    "kvm-amd"
    "kvm-intel"
  ];
  # virtio-console: an emulated serial port is slow and delays boot.
  boot.kernelParams = [
    "console=hvc0"
    "quiet"
    "systemd.show_status=error"
    # We provide our own sshd on vsock, see below.
    "systemd.ssh_auto=no"
    # Faster boot: skip probing legacy devices that Cloud Hypervisor doesn't
    # provide, and checks that don't apply to a VM.
    "8250.nr_uarts=0"
    "i8042.noaux"
    "i8042.nokbd"
    "i8042.nomux"
    "i8042.nopnp"
    "tsc=reliable"
    "no_timer_check"
    "cryptomgr.notests"
    "audit=0"
    "fsck.mode=skip"
    # Side-channel mitigations protect guest processes from each other.
    # Everything in the guest belongs to the agent anyway. The host keeps
    # its own mitigations.
    "mitigations=off"
  ];

  fileSystems."/" = {
    device = "rootfs";
    fsType = "tmpfs";
    options = [ "mode=0755" ];
  };
  fileSystems."/nix/store" = {
    device = "nix-store";
    fsType = "virtiofs";
    options = [ "ro" ];
    neededForBoot = true;
  };

  # Speed up boot and drop what a disk-less single-purpose VM does not need.
  # Partly inspired by https://github.com/cyberus-technology/libvirt-tests/pull/64
  documentation.enable = false;
  environment.defaultPackages = [ ];
  environment.stub-ld.enable = false;
  hardware.enableAllHardware = false;
  hardware.enableRedistributableFirmware = false;
  services.logrotate.enable = false;
  system.switch.enable = false;
  systemd.services.mount-pstore.enable = false;
  nix.enable = false;
  networking.firewall.enable = false;
  networking.hostName = "agent-vm";
  services.timesyncd.enable = false;
  services.udisks2.enable = false;
  systemd.services.systemd-journal-flush.enable = false;
  # Without a machine ID, systemd treats every boot as the first one, which
  # costs time. All VMs can share one ID.
  environment.etc.machine-id.text = "c1a0de5ec0ffee00c1a0de5ec0ffee00\n";
  # These run on every boot because /etc is fresh, and delay sysinit.target.
  systemd.services.systemd-journal-catalog-update.enable = false;
  systemd.services.systemd-update-done.enable = false;
  # No keymap or font: the VM has no screen.
  console.enable = false;
  services.nscd.enable = false;
  system.nssModules = lib.mkForce [ ];

  # Like on the host: builds and file watchers need many open files.
  systemd.settings.Manager.DefaultLimitNOFILE = "524288";
  # Pipes larger than 1 MiB, e.g. for Cloud Hypervisor's integration tests.
  # Otherwise, only root outside of all user namespaces may create them,
  # which rootless Podman can't provide.
  boot.kernel.sysctl = {
    "fs.pipe-max-size" = 33554432;
    "fs.pipe-user-pages-soft" = 0;
  };

  # The guest caches files it reads, including those from virtiofs. With all
  # host RAM, it never runs short of memory and keeps the cache forever, so
  # free page reporting can't return it to the host. Drop it while the VM is
  # idle: re-reading is cheap, as the host has the files in its own cache.
  systemd.services.agent-vm-drop-caches = {
    description = "Return the file cache of an idle VM to the host";
    serviceConfig.Type = "oneshot";
    script = ''
      # 1-minute load average below 1: nothing is building or running.
      read -r load _ </proc/loadavg
      if [ "''${load%%.*}" -lt 1 ]; then
        echo 1 >/proc/sys/vm/drop_caches
      fi
    '';
  };
  systemd.timers.agent-vm-drop-caches = {
    wantedBy = [ "timers.target" ];
    timerConfig = {
      OnBootSec = "1min";
      OnUnitActiveSec = "1min";
      AccuracySec = "5s";
    };
  };

  environment.variables.SSH_AUTH_SOCK = "/run/agent-vm/ssh-agent.sock";
  # Always use the host's daemon. Without it, Nix would quietly fall back to
  # a private store in the VM's home and download everything again.
  environment.variables.NIX_REMOTE = "daemon";
  # Host tools: the host user profile is linked to /etc/profiles/per-user
  # during setup, which is in PATH by default. The host system profile and
  # host cargo-installed tools come last.
  environment.extraInit = ''
    export XDG_RUNTIME_DIR="/run/user/$(id -u)"
    export PATH="$PATH:/run/agent-vm/host-system/sw/bin:/run/agent-vm/host-cargo-bin"
    if [ -r ${configDir}/profile.env ]; then
      . ${configDir}/profile.env
    fi
  '';

  # Runs VMs on the host instead of nested in this VM, see `src/host_vm.rs`.
  environment.systemPackages = [
    (pkgs.writeShellScriptBin "host-vm" ''
      exec ${lib.getExe agentVm} __host-vm "$@"
    '')
  ];

  # The VM is the isolation boundary: root in the guest gains nothing on the
  # host, as the host enforces all policies (shares, ssh-agent, ports, Nix).
  security.sudo.wheelNeedsPassword = false;

  # Rootless Podman. Its storage lives in the guest's RAM: overlayfs can't
  # use virtiofs as upper layer.
  virtualisation.podman = {
    enable = true;
    # For scripts that call `docker`. There is no Docker socket.
    dockerCompat = true;
  };
  virtualisation.containers = {
    storage.settings.storage = {
      driver = "overlay";
      rootless_storage_path = "/var/tmp/containers/$USER";
    };
    # Sessions have no systemd user manager: sshd runs without PAM.
    containersConf.settings.engine = {
      cgroup_manager = "cgroupfs";
      events_logger = "file";
    };
  };

  # VM-specific instructions for the agents, in addition to the user's.
  environment.etc."claude-code/CLAUDE.md".source = ./guest-AGENTS.md;
  # The system config: lower precedence than the user's ~/.codex/config.toml.
  environment.etc."codex/config.toml".source = (pkgs.formats.toml { }).generate "codex-config.toml" {
    developer_instructions = builtins.readFile ./guest-AGENTS.md;
  };
  # The system config: `instructions` adds to the user's, see
  # https://opencode.ai/docs/rules/.
  environment.etc."opencode/opencode.json".text = builtins.toJSON {
    instructions = [ "/etc/claude-code/CLAUDE.md" ];
  };

  systemd.services.agent-vm-setup = {
    description = "Set up the agent-vm session";
    wantedBy = [ "multi-user.target" ];
    # Start right away. Everything it needs (/, /nix/store, /run, /etc,
    # users) is ready when systemd starts. Waiting for sysinit.target would
    # cost about a second, mostly due to systemd's mount rate limit.
    unitConfig.DefaultDependencies = false;
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      ExecStart = lib.getExe setupScript;
      StandardOutput = "journal+console";
    };
  };

  # passt on the host provides the network, including DHCP and DNS with
  # the host's search domains.
  networking.useNetworkd = true;
  networking.useDHCP = false;
  systemd.network.networks."10-passt" = {
    matchConfig.Type = "ether";
    networkConfig.DHCP = "yes";
    # The host's search domains, e.g. for short tailnet names.
    dhcpV4Config.UseDomains = true;
    ipv6AcceptRAConfig.UseDomains = true;
  };
  # Nothing waits for the network. The agent only needs it once it runs.
  systemd.network.wait-online.enable = false;

  systemd.services.agent-vm-nix-daemon =
    lib.recursiveUpdate
      (mkSocketForward "Forward the nix-daemon socket to the host" "/nix/var/nix/daemon-socket/socket"
        ports.nixDaemon
      )
      {
        # Only if the host provides its nix-daemon proxy.
        unitConfig.ConditionPathExists = "${configDir}/nix-daemon";
      };
  systemd.services.agent-vm-ssh-agent =
    mkSocketForward "Forward the ssh-agent socket to the host" "/run/agent-vm/ssh-agent.sock"
      ports.sshAgent;

  # Started by guest-setup.sh for each port forward (--port, --publish).
  systemd.services."agent-vm-port@" = {
    description = "Forward TCP port %i between host and guest";
    unitConfig.DefaultDependencies = false;
    serviceConfig = {
      ExecStart = "${lib.getExe portForward} %i";
      Restart = "always";
    };
  };

  # Without --ssh, the host's ssh-agent refuses logins. GitHub then works
  # via HTTPS and the GitHub token, see guest-setup.sh.
  environment.etc."agent-vm/github-https.gitconfig".text = ''
    [url "https://github.com/"]
      insteadOf = git@github.com:
      insteadOf = ssh://git@github.com/
    [credential "https://github.com"]
      helper =
      helper = !gh auth git-credential
  '';

  # The host connects via vsock. Authentication uses a per-VM key.
  services.openssh = {
    enable = true;
    startWhenNeeded = true;
    openFirewall = false;
    hostKeys = [
      {
        type = "ed25519";
        # Generated by the host for each VM, see `src/session.rs`.
        path = "${configDir}/ssh_host_ed25519_key";
      }
    ];
    authorizedKeysFiles = lib.mkForce [ "${configDir}/authorized_keys" ];
    settings = {
      PasswordAuthentication = false;
      KbdInteractiveAuthentication = false;
      PermitRootLogin = "no";
      AcceptEnv = [ "COLORTERM" ];
      # Login only works with the per-VM key, and the user has no password.
      # Without PAM, sshd doesn't wait for setuid helpers or start a systemd
      # user manager per login. guest-setup.sh creates XDG_RUNTIME_DIR.
      UsePAM = false;
    };
  };
  systemd.sockets.sshd = {
    listenStreams = lib.mkForce [ "vsock::22" ];
    unitConfig.DefaultDependencies = false;
  };
  # The host generates the host key.
  systemd.services.sshd-keygen.enable = false;
  # Connections are accepted early, but served only after the setup.
  systemd.services."sshd@" = {
    unitConfig.DefaultDependencies = false;
    # Also the setuid wrappers (sudo, newuidmap for Podman) and /var/tmp.
    after = [
      "agent-vm-setup.service"
      "suid-sgid-wrappers.service"
      "systemd-tmpfiles-setup.service"
    ];
    requires = [ "agent-vm-setup.service" ];
    wants = [
      "suid-sgid-wrappers.service"
      "systemd-tmpfiles-setup.service"
    ];
  };
  systemd.services."serial-getty@hvc0".enable = false;
  systemd.services."getty@tty1".enable = false;
  systemd.services."autovt@".enable = false;
}
