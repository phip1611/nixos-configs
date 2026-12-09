# NixOS configuration of the agent-vm guest.
#
# The guest has no disk: the root file system is a tmpfs, and /nix/store comes
# read-only from the host via virtiofs. Everything session-specific, e.g. the
# user, is read at boot from the "config" share that the host prepares for
# each VM. Thus, one guest closure serves all users and sessions.
{
  lib,
  pkgs,
  modulesPath,
  ...
}:

let
  setupScript = pkgs.writeShellApplication {
    name = "agent-vm-setup";
    runtimeInputs = with pkgs; [
      bash
      coreutils
      getent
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
  boot.kernelModules = [ "virtio_balloon" ];
  # We use virtio-console instead of a serial port for performance reasons.
  boot.kernelParams = [
    "console=hvc0"
    "quiet"
    "systemd.show_status=error"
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
  security.sudo.enable = false;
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

  # Turns the generic guest into this session's VM, based on the config
  # share from the host, e.g. by creating the host's user. See guest-setup.sh.
  systemd.services.agent-vm-setup = {
    description = "Set up the agent-vm session";
    wantedBy = [ "multi-user.target" ];
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      ExecStart = lib.getExe setupScript;
      StandardOutput = "journal+console";
    };
  };
  # Until the host can connect via SSH, the console is the way in.
  services.getty.autologinUser = "root";

  networking.hostName = "agent-vm";

  # Like on the host: builds and file watchers need many open files.
  systemd.settings.Manager.DefaultLimitNOFILE = "524288";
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
}
