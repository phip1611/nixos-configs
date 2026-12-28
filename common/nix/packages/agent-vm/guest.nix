# NixOS configuration of the agent-vm guest.
#
# The guest has no disk: the root file system is a tmpfs, and /nix/store comes
# read-only from the host via virtiofs. Everything session-specific (user,
# shared directories, host profile paths) is read at boot from the "config"
# share that the host prepares for each VM. Thus, one guest closure serves all
# users and sessions.
{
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
    clipboard = 1027;
  };

  # Pastes images from the host's clipboard, see `src/clipboard.rs`. Only
  # what Claude Code runs on Ctrl+V. It copies via OSC 52 over SSH, not via
  # xclip.
  xclip = pkgs.writeShellApplication {
    name = "xclip";
    runtimeInputs = with pkgs; [
      coreutils
      socat
    ];
    text = ''
      if [ "$*" = "-selection clipboard -o -t TARGETS" ]; then
        request=types
      elif [ $# = 5 ] && [ "$1 $2 $3 $4" = "-selection clipboard -o -t" ]; then
        request="get $5"
      else
        echo "xclip: only pasting images from the host is supported" >&2
        exit 1
      fi
      out=$(mktemp)
      trap 'rm -f "$out"' EXIT
      printf '%s\n' "$request" | socat -t 30 - VSOCK-CONNECT:2:${toString ports.clipboard} >"$out"
      # The host sends nothing if there is no such image.
      [ -s "$out" ] || exit 1
      cat "$out"
    '';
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

  setupScript = pkgs.writeShellApplication {
    name = "agent-vm-setup";
    runtimeInputs = with pkgs; [
      bash
      coreutils
      diffutils
      getent
      findutils
      sqlite # Codex's session index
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
  # We use virtio-console instead of a serial port for performance reasons.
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
    # Transparent huge pages for memory that asks for them. Explicit, so that
    # a different kernel default can't silently make the VM slower.
    "transparent_hugepage=madvise"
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

  # Speed up boot and drop what a single-purpose VM does not need.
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
  systemd.services."serial-getty@hvc0".enable = false;
  systemd.services."getty@tty1".enable = false;
  systemd.services."autovt@".enable = false;

  # Turns the generic guest into this session's VM, based on the config
  # share from the host, e.g. by creating the host's user. See guest-setup.sh.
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
  # Host tools: the host user profile is linked to /etc/profiles/per-user
  # during setup, which is in PATH by default. The host system profile and
  # host cargo-installed tools come last. The guest's xclip comes first, so
  # that it wins over an xclip of the host.
  environment.extraInit = ''
    export XDG_RUNTIME_DIR="/run/user/$(id -u)"
    export PATH="${xclip}/bin:$PATH"
    export PATH="$PATH:/run/agent-vm/host-system/sw/bin:/run/agent-vm/host-cargo-bin"
    if [ -r ${configDir}/profile.env ]; then
      . ${configDir}/profile.env
    fi
  '';

  # The session's terminal: sshd only listens on vsock port 22, see
  # `systemd.sockets.sshd` below, and starts once per connection. It only
  # accepts the login key that the host generates for each VM, and its host
  # key comes from the host as well, see `src/session.rs`.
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
      # `AGENT_VM_ARGS`: how agent-vm was started, see `ARGS_ENV` in
      # `src/host.rs`.
      AcceptEnv = [
        "COLORTERM"
        "AGENT_VM_ARGS"
      ];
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
  # The host generates the host key and passes it through the config share.
  systemd.services.sshd-keygen.enable = false;
  # systemd accepts the host's connection as soon as the socket listens, but
  # starts sshd for it only after the setup has mounted the config share with
  # the keys and created the user. Thus, the connection waits for the setup
  # instead of failing.
  systemd.services."sshd@" = {
    unitConfig.DefaultDependencies = false;
    # Without the default dependencies, the session would start before the
    # setuid wrappers exist, e.g. /run/wrappers/bin/sudo, and before Docker's
    # socket listens.
    after = [
      "agent-vm-setup.service"
      "docker.socket"
      "suid-sgid-wrappers.service"
    ];
    requires = [ "agent-vm-setup.service" ];
  };

  networking.hostName = "agent-vm";
  # passt on the host provides the network, including DHCP and DNS with
  # the host's search domains.
  networking.useNetworkd = true;
  networking.useDHCP = false;
  systemd.network.networks."10-passt" = {
    # Only passt's device, not e.g. the veth devices of containers. It is the
    # guest's only virtio-net device: agent-vm passes no other, and Cloud
    # Hypervisor has no API socket that could hot-plug one.
    matchConfig.Driver = "virtio_net";
    networkConfig.DHCP = "yes";
    # passt offers MTU 65520, which makes traffic between the VM and the host
    # several times faster. networkd ignores it by default.
    dhcpV4Config.UseMTU = true;
    # The host's search domains, e.g. for short tailnet names.
    dhcpV4Config.UseDomains = true;
    ipv6AcceptRAConfig.UseDomains = true;
  };
  # Nothing waits for the network. The agent only needs it once it runs.
  systemd.network.wait-online.enable = false;

  environment.variables.SSH_AUTH_SOCK = "/run/agent-vm/ssh-agent.sock";
  systemd.services.agent-vm-ssh-agent =
    mkSocketForward "Forward the ssh-agent socket to the host" "/run/agent-vm/ssh-agent.sock"
      ports.sshAgent;
  # Git over HTTPS uses the GitHub token, like `gh`.
  environment.etc.gitconfig.text = ''
    [credential "https://github.com"]
      helper =
      helper = !gh auth git-credential
  '';
  # Always use the host's daemon. Without it, Nix would quietly fall back to
  # a private store in the VM's home and download everything again.
  environment.variables.NIX_REMOTE = "daemon";
  systemd.services.agent-vm-nix-daemon = lib.mkMerge [
    (mkSocketForward "Forward the nix-daemon socket to the host" "/nix/var/nix/daemon-socket/socket"
      ports.nixDaemon
    )
    # Written by the setup if the host gives the guest a nix-daemon.
    { unitConfig.ConditionPathExists = "/run/agent-vm/nix"; }
  ];

  # Like on the host: builds and file watchers need many open files.
  systemd.settings.Manager.DefaultLimitNOFILE = "524288";
  # systemd holds back all mount jobs (e.g. /run/wrappers for sudo) while it
  # rate limits reading the mount table, by default after 5 changes in 1 s.
  # The setup's shares and the scratch disk reach that at every boot, which
  # delayed the session by up to a second.
  systemd.managerEnvironment.SYSTEMD_DEFAULT_MOUNT_RATE_LIMIT_BURST = "50";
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

  # VM-specific instructions for the agents, in addition to the user's.
  # Claude Code reads this managed file first, then ~/.claude/CLAUDE.md, then
  # the project's CLAUDE.md files. It joins them without precedence, so the
  # file itself says that its rules win.
  environment.etc."claude-code/CLAUDE.md".source = ./guest-AGENTS.md;
  # Codex gets them as developer instructions, besides ~/.codex/AGENTS.md and
  # the project's AGENTS.md files. This system config has lower precedence
  # than the user's ~/.codex/config.toml: `developer_instructions` there
  # would replace them.
  environment.etc."codex/config.toml".source = (pkgs.formats.toml { }).generate "codex-config.toml" {
    developer_instructions = builtins.readFile ./guest-AGENTS.md;
  };

  # The VM is the isolation boundary: root in the guest gains nothing on the
  # host, as the host enforces all policies (shares, ssh-agent, Nix).
  security.sudo-rs = {
    enable = true;
    # For all users: the user only exists at runtime, see `guest-setup.sh`.
    extraRules = [
      {
        users = [ "ALL" ];
        commands = [
          {
            command = "ALL";
            options = [ "NOPASSWD" ];
          }
        ];
      }
    ];
  };
  # Rootful Docker, as on most hosts: unlike rootless containers, it can
  # give containers the privileges of root, e.g. for hugepages or larger
  # pipes. Root in the guest gains nothing on the host, see sudo above.
  virtualisation.docker = {
    enable = true;
    # Starts on first use, via its socket.
    enableOnBoot = false;
  };
  systemd.sockets.docker = {
    # Listens right away instead of after sysinit.target, see `sshd@`.
    unitConfig.DefaultDependencies = false;
    # The user only exists at runtime, so NixOS can't add it to the docker
    # group. Access to the socket is root in the guest, like sudo.
    socketConfig.SocketMode = lib.mkForce "0666";
  };
  # A disk from the host for large files that don't need to last, so that
  # they don't take the guest's RAM: Docker's images and containers, which
  # can be gigabytes, and /var/tmp. Not virtiofs: overlayfs can't use it as
  # upper layer. The host formats the disk at each start, see `create()` in
  # `src/scratch.rs`. More directories can become bind mounts of it, like
  # the ones below.
  fileSystems."/scratch" = {
    device = "/dev/disk/by-id/virtio-scratch";
    fsType = "ext4";
    # The kernel would otherwise zero the inode tables in the background, up
    # to a few GiB. The disk is new and reads as zeros anyway.
    options = [ "noinit_itable" ];
  };
  fileSystems."/var/lib/docker" = {
    device = "/scratch/docker";
    fsType = "none";
    options = [ "bind" ];
    depends = [ "/scratch" ];
  };
  fileSystems."/var/tmp" = {
    device = "/scratch/tmp";
    fsType = "none";
    options = [ "bind" ];
    depends = [ "/scratch" ];
  };
  # Creates the sources of the bind mounts on the new, empty disk.
  systemd.services.scratch-dirs = {
    unitConfig.DefaultDependencies = false;
    requires = [ "scratch.mount" ];
    after = [ "scratch.mount" ];
    before = [
      "var-lib-docker.mount"
      "var-tmp.mount"
    ];
    requiredBy = [
      "var-lib-docker.mount"
      "var-tmp.mount"
    ];
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
    };
    script = ''
      install -d -m 0710 /scratch/docker
      install -d -m 1777 /scratch/tmp
    '';
  };
}
