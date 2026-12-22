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

  hostname = "tinylinux";

  # Fixed, well-known passwords: the initrd only runs in throwaway test VMs.
  # Hashes are from `openssl passwd -6 -salt tinylinux <password>`.
  rootPassword = "root";
  testUser = "test";
  testPassword = "test";
  rootPasswordHash = "$6$tinylinux$6AC3QwjthTv9gAXkDNO1VzFegXDGigFH8ijtolfzE/FAnZPH5A/rjHH80ZCN4qdElyTjh8IQlILzq8WgXO8qf/";
  testPasswordHash = "$6$tinylinux$7RZEJuWxlD3JAZjiMWBXVtWiz8/ahZmJlV5hWrmAoMJWNduVkxLXVd0yGMkY/YqZhTDJgfpUAxuArhxzKzvSc/";

  # Files in the Nix store can't be setuid, so rcS creates a setuid copy of
  # busybox here at boot. `su` needs it to switch from the test user to root.
  wrappersDir = "/run/wrappers/bin";

  # The one and only shell (a bash shell) the user sees. Due to the nature of
  # how I use these initrds, the machine is gracefully shut down once the
  # shell is exited (`exit` or `CTRL+D`).
  #
  # This is deliberately not `/bin/sh`: anything that runs `/bin/sh -c ...`
  # must get a normal shell, not an interactive one that powers off.
  initShell = writers.writeBash "init-shell" ''
    source /etc/profile

    # Set shell prompt. It also shows the user after `su`.
    export PS1='bash/\u\$ '

    # A serial console has no window size, so tools like htop assume 80x24.
    # `resize` asks the terminal for its size. Run it again after resizing
    # the terminal window.
    resize >/dev/null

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
  # Smaller than the default gzip and faster to decompress at boot.
  # Requires CONFIG_RD_ZSTD=y.
  compressor = "zstd";
  contents = [
    # Forwards the init-responsibility to "init" of busybox.
    #
    # The init tool properly sets up signals as Linux expects a typical
    # init process to do. For example, this is needed to prevent SIGINIT
    # resulting in a "attempted to kill init" kernel panic.
    #
    # The kernel unpacks the initrd into the rootfs, the bottom of the
    # mount tree, where pivot_root() doesn't work. Tools such as passt and
    # virtiofsd need pivot_root() for their sandboxes. Therefore, /init
    # first puts a bind mount of the initramfs (same files, nothing
    # copied) on top of /, chroots into it, and then execs busybox init,
    # which keeps PID 1.
    {
      symlink = "/init";
      object = writeScript "init" ''
        #!${busybox'}/bin/sh
        PATH=${busybox'}/bin
        mkdir /newroot
        mount -o bind / /newroot
        cd /newroot
        mount --move . /
        rmdir newroot
        exec chroot . ${busybox'}/bin/init
      '';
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
        export PATH=${wrappersDir}:${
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
        echo "Users: root (password: ${rootPassword}),"
        echo "       ${testUser} (password: ${testPassword})"

        mkdir -p /proc /sys /tmp /run /var /var/log
        mount -t proc none /proc
        mount -t sysfs none /sys
        mount -t tmpfs none /tmp
        mount -t tmpfs none /run

        # Setuid copy of busybox, so the test user can switch to root via
        # `su` (busybox runs the applet named like the file). The test user
        # also gets a home directory.
        mkdir -p ${wrappersDir}
        cp ${busybox'}/bin/busybox ${wrappersDir}/su
        chmod 4755 ${wrappersDir}/su

        mkdir -p /home/${testUser}
        chown ${testUser}:${testUser} /home/${testUser}

        # The kernel creates all device nodes in devtmpfs, also for devices
        # that are hot-plugged later. Requires CONFIG_DEVTMPFS=y.
        mount -t devtmpfs none /dev
        mkdir -p /dev/pts /dev/shm
        mount -t devpts none /dev/pts
        mount -t tmpfs none /dev/shm

        mount -t tracefs none /sys/kernel/tracing
        mount -t debugfs none /sys/kernel/debug
        mount -t cgroup2 none /sys/fs/cgroup

        hostname ${hostname}
        ip link set lo up

        # Setup acpid (for power-button events)
        ${acpidSetup.setupScript}
      '';
    }
    # Minimal user database: root, an unprivileged test user, and nobody.
    #
    # Programs such as passt expect the unprivileged user nobody (65534),
    # which is also the kernel's overflow id for unmapped ids. The names
    # follow NixOS.
    {
      symlink = "/etc/passwd";
      object = writeText "passwd" ''
        root:x:0:0:root:/:/bin/sh
        ${testUser}:x:1000:1000:${testUser}:/home/${testUser}:${bashInteractive}/bin/bash
        nobody:x:65534:65534:nobody:/:${busybox'}/bin/false
      '';
    }
    {
      symlink = "/etc/group";
      object = writeText "group" ''
        root:x:0:
        ${testUser}:x:1000:
        nogroup:x:65534:
      '';
    }
    {
      symlink = "/etc/shadow";
      object = writeText "shadow" ''
        root:${rootPasswordHash}:::::::
        ${testUser}:${testPasswordHash}:::::::
        nobody:!:::::::
      '';
    }
    {
      symlink = "/etc/hosts";
      object = writeText "hosts" ''
        127.0.0.1 localhost ${hostname}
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
