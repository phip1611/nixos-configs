# NixOS configuration of the agent-vm guest.
#
# The guest has no disk: the root file system is a tmpfs, and /nix/store comes
# read-only from the host via virtiofs.
{
  lib,
  modulesPath,
  ...
}:

{
  imports = [ (modulesPath + "/profiles/minimal.nix") ];

  # The guest's system state lives on a tmpfs and is gone after each run.
  # Thus, there is nothing to migrate, and stateVersion can follow the
  # release.
  system.stateVersion = lib.trivial.release;

  # Direct kernel boot: the host passes kernel, initrd, and init.
  boot.loader.grub.enable = false;
  boot.initrd.availableKernelModules = [ "virtio_pci" ];
  boot.initrd.kernelModules = [ "virtiofs" ];
  boot.kernelModules = [ "virtio_balloon" ];
  # We use virtio-console instead of a serial port for performance reasons.
  boot.kernelParams = [ "console=hvc0" ];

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

  # The host's nix-daemon builds, if anything.
  nix.enable = false;
  security.sudo.enable = false;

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
