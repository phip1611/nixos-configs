# Nix derivation that creates a minimal initrd for Linux.
#
# The initrd sets up a minimal typical Linux environment and contains CLI tools
# from busybox, bash as shell, and optionally additional tools. Before it hands
# over control to the shell, it ensures that typical device nodes and kernel
# file systems, such as /dev/, /sysfs, /tmp, and /proc are available.
# Basically, this forms the userspace of a custom tiny Linux distribution.
#
# The user sees a bash shell. Once the bash shell is exited with CTRL+D or
# `exit`, the system is powered off.

{
  # Packages
  bashInteractive,
  busybox,

  # Helpers
  callPackage,
  lib,
  makeInitrd,
  writeScript,
  writeText,
  writers,

  # Additional packages in PATH.
  additionalPackages ? [ ],
  # Additional files in initrd.
  # ```
  # {
  #   symlink = "/location";
  #   object = some_derivation;
  # }
  # ```
  additionalFiles ? [ ],
}:

let
  acpidSetup = callPackage ./busybox-acpid.nix { };

  # The single busybox build used for init and all applets.
  busybox' = busybox.override {
    extraConfig = ''
      CONFIG_FEATURE_DATE_NANO y
    '';
  };

  # The one and only shell (a bash shell) the user sees. Due to the nature of
  # how I use these initrds, the machine is gracefully shut down once the
  # shell is exited (`exit` or `CTRL+D`).
  #
  # This is deliberately not `/bin/sh`: anything that runs `/bin/sh -c ...`
  # must get a normal shell, not an interactive one that powers off.
  initShell = writers.writeBash "init-shell" ''
    source /etc/profile

    # Set shell prompt
    export PS1="bash/root# "

    # Enter bash.
    # cttyhack required because we use the serial console
    # https://github.com/brgl/busybox/blob/master/shell/cttyhack.c
    setsid cttyhack bash

    echo Exited init shell. Shutting down the system.

    # Poweroff after CTRL+D or exit
    poweroff -f
  '';
in
makeInitrd {
  contents = [
    # Forwards the init-responsibility to "init" of busybox.
    #
    # The init tool properly sets up signals as Linux expects a typical
    # init process to do. For example, this is needed to prevent SIGINIT
    # resulting in a "attempted to kill init" kernel panic.
    {
      symlink = "/init";
      object = "${busybox'}/bin/init";
    }
    # Without this file, busybox's init uses a built-in default that also
    # starts shells on tty2-4 and refers to commands that are not in its
    # PATH. Nix store paths contain no shell metacharacters, so init runs
    # these commands directly and not via `/bin/sh -c`.
    #
    # Format: <tty>::<action>:<command>, where an empty tty means
    # /dev/console. See https://git.busybox.net/busybox/tree/examples/inittab
    {
      symlink = "/etc/inittab";
      object = writeText "inittab" ''
        ::sysinit:/etc/init.d/rcS
        ::askfirst:${initShell}
        ::ctrlaltdel:${busybox'}/bin/reboot
        ::shutdown:${busybox'}/bin/umount -a -r
      '';
    }
    # Common shell configuration/source.
    {
      symlink = "/etc/profile";
      object = writeScript "configure-shell-env" ''
        export PATH=${
          lib.makeBinPath (
            additionalPackages
            ++ [
              bashInteractive
              busybox'
            ]
          )
        }
      '';
    }
    # Set up some typical file-system nodes, create device-nodes.
    #
    # This file is called by the init tool of busybox. By convention, this
    # file is a shell script. See https://unix.stackexchange.com/a/56171/196386
    {
      symlink = "/etc/init.d/rcS";
      object = writers.writeBash "init-sys-fs-and-device-nodes" ''
        source /etc/profile

        echo =================================
        echo 🎉 HELLO FROM PHIPS TINY LINUX 🎉
        echo =================================

        mkdir -p /proc /sys /tmp /run /var /var/log
        mount -t proc none /proc
        mount -t sysfs none /sys
        mount -t tmpfs none /tmp
        mount -t tmpfs none /run

        # Create device nodes.
        mdev -s

        # Setup acpid (for power-button events)
        ${acpidSetup.setupScript}
      '';
    }
    # Standard location for scripts and programs that need a POSIX shell.
    {
      symlink = "/bin/sh";
      object = "${busybox'}/bin/sh";
    }
  ]
  ++ acpidSetup.initrdContents
  ++ additionalFiles;
}
