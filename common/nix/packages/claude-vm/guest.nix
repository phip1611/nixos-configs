# NixOS configuration of the claude-vm guest.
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
    name = "claude-vm-setup";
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
  boot.initrd.availableKernelModules = [ "virtio_pci" ];
  boot.initrd.kernelModules = [ "virtiofs" ];
  # virtio-console: an emulated serial port is slow and delays boot.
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
  networking.hostName = "claude-vm";
  security.sudo.enable = false;

  # Until the host can connect via SSH, the console is the way in.
  services.getty.autologinUser = "root";

  programs.zsh.enable = true;

  systemd.services.claude-vm-setup = {
    description = "Set up the claude-vm session";
    wantedBy = [ "multi-user.target" ];
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      ExecStart = lib.getExe setupScript;
      StandardOutput = "journal+console";
    };
  };
}
