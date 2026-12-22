{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.bootitems;
  bootitems = pkgs.phip1611.bootitems;
  libutil = pkgs.phip1611.libutil;

  inherit (pkgs) pkgsUnstable;

  tinyToyKernelElf64 = libutil.builders.flattenDrv {
    drv = bootitems.tinytoykernel;
    artifactPath = "kernel.elf64";
  };

  # The boot items below /etc, each mapping the name of the link to its
  # target.
  firmware = {
    # Not yet in Hydra / NixOS Cache
    # "bootitems/rust-hypervisor-firmware" = "${pkgsUnstable.rust-hypervisor-firmware}/shell.efi";
    "bootitems/edk2-uefi-shell.efi" = "${pkgsUnstable.edk2-uefi-shell}/shell.efi";
    "bootitems/OVMF_CODE.fd" = "${pkgsUnstable.OVMF.fd}/FV/OVMF_CODE.fd";
    "bootitems/OVMF.fd" = "${pkgsUnstable.OVMF.fd}/FV/OVMF.fd";
    "bootitems/tinytoykernel.elf32" = "${bootitems.tinytoykernel}/kernel.elf32";
    "bootitems/tinytoykernel.elf64" = "${bootitems.tinytoykernel}/kernel.elf64";
    "bootitems/tinytoykernel.efi" = "${libutil.images.x86.createMultibootEfi {
      kernel = tinyToyKernelElf64;
    }}";
    "bootitems/tinytoykernel.iso" = "${libutil.images.x86.createMultibootIso {
      kernel = tinyToyKernelElf64;
    }}";
  };

  # Maḱe the linux kernels accessible in "/etc/bootitems" as vmlinux (ELF)
  # and bzImage with a path reflecting the version number (x.y and x.y.z).
  #
  # The attribute name corresponds to the symlink name.
  kernels = lib.concatMapAttrs (
    name: kernel:
    let
      bzImage = "${kernel}/bzImage";
      vmlinux = "${libutil.builders.extractVmlinux kernel}/vmlinux";
      prefix = "bootitems/linux/kernel_minimal";
    in
    {
      "${prefix}/${name}.bzImage" = bzImage;
      "${prefix}/${name}.vmlinux" = vmlinux;
    }
  ) bootitems.linux.kernels;

  # Maḱe the initrds accessible.
  #
  # The attribute name corresponds to the symlink name.
  initrds = lib.concatMapAttrs (
    name: initrd:
    let
      prefix = "bootitems/linux/initrd_minimal";
    in
    {
      "${prefix}/${name}" = "${initrd}/initrd";
    }
  ) bootitems.linux.initrds;
in
{
  options.phip1611.bootitems = {
    enable = lib.mkEnableOption "Place various ready-to-use bootitems (kernels, initrds) in /etc/bootitems for OS development";
  };
  config = lib.mkIf cfg.enable {
    # Pre-requisites
    phip1611.bootitems-overlay.enable = true;
    phip1611.libutil-overlay.enable = true;

    # Links directly into /nix/store instead of via /etc/static: they also
    # work where only /nix/store is shared, e.g. in agent-vm's VMs.
    environment.etc =
      lib.pipe
        [ firmware kernels initrds ]
        [
          lib.mergeAttrsList
          (lib.mapAttrs (
            _: source: {
              inherit source;
              mode = "direct-symlink";
            }
          ))
        ];
  };
}
