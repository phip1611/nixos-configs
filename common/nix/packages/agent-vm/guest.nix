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
}
