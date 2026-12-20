# Configuration for acpid from busybox to properly handle power-off
# (power-button) events.
#
# The kernel needs the following config:
# - ACPI_BUTTON=y
# - ACPI_TINY_POWER_BUTTON=n

{ writeShellScript, writers }:

let
  # The content of the script that is executed when an ACPI PWRF/power event is
  # discovered by acpid.
  #
  # As this runs in the background, we need to write the message directly to the
  # terminal device.
  powerOffScript = writeShellScript "power" ''
    echo "acpid: power-button pressed. Executing \"poweroff -f\" now" > /dev/console
    poweroff -f
  '';

  # Config for acpid.
  #
  # Maps events with name `key` (left) to `/etc/acpi/<value>` (right).
  # The latter must be an executable.
  config = writers.writeText "acpid.conf" ''
    PWRF power
  '';

  # Set's up the environment and configuration for acpid (from busybox)
  # to handle ACPI events. ACPI receives those events from the Linux kernel.
  # Currently, this is only relevant for the power-button event.
  #
  # Info: This config is incompatible with acpid from the "acpid2" project
  #       (https://sourceforge.net/projects/acpid2/)!
  #
  # For more information see:
  # - https://github.com/brgl/busybox/blob/master/util-linux/acpid.c
  # - https://wiki.alpinelinux.org/wiki/Busybox_acpid
  setupScript = writeShellScript "acpid-setup" ''
    if ! command -v acpid >/dev/null; then
      echo "error: acpid not found!"
      exit 1
    fi

    # acpid daemonizes before it opens the input devices, so its exit code and
    # log don't tell whether it is listening. Check the precondition instead.
    if ! ls /dev/input/event* >/dev/null 2>&1; then
      echo "warning: no /dev/input/event* devices; acpid won't see the power button."
      echo "Is CONFIG_ACPI_BUTTON enabled? See /var/log/acpid.log for details."
    fi

    # Start acpid (acpi daemon) in background.
    acpid
  '';
in
{
  inherit setupScript;
  initrdContents = [
    {
      symlink = "/etc/acpid.conf";
      object = config;
    }
    {
      symlink = "/etc/acpi/power";
      object = powerOffScript;
    }
  ];
}
