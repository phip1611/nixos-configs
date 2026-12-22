# Linux bootitems

Minimal Linux kernel with a corresponding initrd.

## About / Use Case

This is useful to test functionality and configuration options of Linux or how
VMMs run this guest and present virtual hardware. It is intended to connect to
the root shell via the serial device.

Example:

```console
qemu-system-x86_64 \
  -kernel ./kernel \
  -append "console=ttyS0" \
  -initrd ./initrd \
  -serial stdio \
  -m 1024M
```

For a faster boot, pass the uncompressed `vmlinux` from `bootitems-combined`
instead of the `bzImage`. QEMU and Cloud Hypervisor then boot it via the PVH
entry point, which skips the kernel decompression (about 40 ms):

```console
cloud-hypervisor \
  --kernel ./stable.vmlinux \
  --cmdline "console=ttyS0" \
  --initramfs ./initrd_minimal \
  --serial tty \
  --console off \
  --memory size=1G
```

This is tested on x86_64 only. As the initrd can become quite big, I recommend
to use not less than 700MB of RAM.

## initrd functionality

### minimal

- bash
- busybox (coreutils, `ip`, `vi`, and more)
- mounted `/proc`, `/sys`, `/dev` (devtmpfs), `/dev/pts`, `/dev/shm`, `/tmp`,
  `/run`, tracefs, debugfs, and cgroup2
- loopback network interface is up
- `/` is a bind mount of the initramfs, so `pivot_root()` works, e.g. for the
  sandboxes of passt and virtiofsd
- the shell starts as `root` (password `root`), and `su test` switches to the
  unprivileged user `test` (password `test`)
- power button and shell exit power off the machine

### default

Everything from minimal initrd plus:

- curl, ethtool, iperf3, and socat (also for vsock)
- iproute2 (`ip` and `ss`) and tcpdump
- fio
- cpuid, msr-tools, and numactl
- dmidecode, pciutils, and usbutils
- htop, memtouch, strace, stress-ng, and trace-cmd
- bpftool
- `lsblk`, `lscpu`, `lsirq`, and `lsns`
- `chcpu`, `chmem`, and `lsmem` for CPU and memory hotplug
- jq
- kexec-tools
- `e2fsck`, `mkfs.ext4`, and `resize2fs`

### vmms

Everything from default initrd plus:

- Cloud Hypervisor, with passt and virtiofsd as vhost-user backends for
  virtio-net and virtio-fs
- the stable kernel and the minimal initrd in `/etc/bootitems` for nested
  guests

## Kernel

### Supported Versions

The kernel configuration is originally based on a
`$ make tinyconfig`-configuration of a `v6.8` kernel and might be occasionally
updated to work on the latest stable version. However, there are no strong
kernel version expectations as the required features are rather basic. Other
versions have not been tested.


### Add, Alter or Remove Configurations

To modify and tweak the configuration, it is recommended to locally check out
Linux from source and perform the following steps:

- `$ cp <path>/kernel.config <linux-src>/.config`
- `$ ln -s <path>/shell.nix <linux-src>/shell.nix`
- `$ nix-shell --pure --command "make clean|mrproper"` (optional)
- `$ nix-shell --pure --command "make menuconfig"`
- `$ nix-shell --pure --command "make bzImage -j $(nproc)"`
- `$ cp <linux-src>/.config <path>/kernel.config` (copy updated config back)

### Kernel Features & Configuration

All drivers are built-in (i.e., no module) and no drivers are loaded from the
initrd.

#### General Hardware Features & Drivers

- x86, with 64-bit, SMP (up to 512 CPUs), NUMA
- hypervisor detection
- timers: hpet, pm_timer
- IOMMU
- memory: no swap, huge pages (incl. hugetlbfs), userfaultfd, and hotplug
  via ACPI and virtio-mem
- core scheduling for SMT
- some hardware/firmware/memory sanity checks
- serial device
- PS2 and i8042
- Para-virtualization support (for KVM)

#### Binary Structure

- BTF debug info
- Relocatable Kernel
- Xen PVH entry
- EFI stub (boots as an EFI application, e.g. with OVMF)

#### Device and Subsystem Drivers

- USB (UHCI, EHCI, XHCI (incl. debug capability))
- PCI/PCIe and MSI
- serial I/O ports plus serial device
- virtio: balloon, blk, fs, iommu, mem, net, pmem, rng, sockets
- for nested VMs: KVM, TUN (tap devices), and VFIO (PCI passthrough)

#### Convenience, User Experience, and APIs

- TTY via Serial
- printk: the console only shows warnings and errors, as every console
  byte slows down the boot. Add `loglevel=7` to the command line to see all
  messages, or read them with `dmesg`.
- initrd loading, ELF files, and shebang executables
  - decompress: gzip, bzip2, lzma, xz, lz0, lz4, zstd
- kernel config file is available at runtime via `/proc/config.gz`
- `/dev/[u]random` subsystem
- `/dev/mem` subsystem
- `/proc/kcore` for live debugging, e.g. with drgn or gdb
- `/proc` and `/sys` file systems, and devtmpfs for `/dev`
- tmpfs
- `/dev/cpuid` and `/dev/msr` subsystems
- `/dev/event` subsystem (`CONFIG_INPUT` and event interface)
- eBPF with JIT
- multiuser, namespaces (incl. user namespaces), cgroups with the cpu, cpuset,
  memory, and pids controllers
- debugging helpers: verbose printk logs, tracing (incl. kprobes and syscall
  tracepoints), stacktraces, debugfs, and GDB scripts (`lx-*` commands)
- Magic SysRq (also via a serial BREAK), soft-lockup and hung-task detection,
  and pvpanic
- every oops panics the kernel (with `panic=-1`, the VM exits)

#### Block Devices & File Systems

- basic block device support
- no ATA, SATA, or IDE: attach disks via virtio-blk (QEMU: `-drive if=virtio`)
- null_blk (`/dev/nullb0`): a block device without storage, e.g. for fio
- EXT2, EXT4, squashfs, and VFAT (e.g. EFI system partitions)
- virtio-pmem as `/dev/pmem0`, with DAX (`mount -o dax`), and FUSE_DAX
- async I/O

#### Networking

- LAN/Ethernet but no WLAN/Wi-Fi
- IPv4 but no IPv6

#### System Calls

- epoll
- eventfd
- file locking (`flock()` and `fcntl()` locks)
- futex
- inotify
- kexec, incl. `kexec_file_load()` (`kexec -s`) and kdump (`crashkernel=` and
  `/proc/vmcore`)
- open by file handle (`name_to_handle_at()`)
- `process_vm_readv()` and `process_vm_writev()`
- seccomp
- signalfd
- System V IPC
- timerfd

#### ACPI

- ACPI Power, ACPI Sleep State, ACPI power button handling
  - `CONFIG_ACPI_BUTTON` can be set to `=n` and `CONFIG_ACPI_TINY_POWER_BUTTON`
    set to `=y`

#### Other

- plus all transitive dependencies
