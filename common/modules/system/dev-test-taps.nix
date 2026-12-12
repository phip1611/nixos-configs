# Persistent multi-queue tap devices (tap0-tap3) for test VMs. One can attach
# a Cloud Hypervisor (or QEMU) VM to them without root or per-run setup, e.g.
# `cloud-hypervisor ... --net tap=tap0,num_queues=4`. Guests use
# a static IP from the tap's subnet with the tap's address as gateway, and
# can reach the host, each other, and the internet (NAT).
#
# Each tap gets a /26 of TEST-NET-1 (192.0.2.0/24) [0]. That range is reserved
# for documentation, so no LAN, VPN, or tailnet route clashes with it:
#
#   tap0  192.0.2.1/26    guests .2-.62
#   tap1  192.0.2.65/26   guests .66-.126
#   tap2  192.0.2.129/26  guests .130-.190
#   tap3  192.0.2.193/26  guests .194-.254
#
# [0]: https://www.rfc-editor.org/rfc/rfc5737

{
  config,
  lib,
  ...
}:

let
  cfg = config.phip1611.common.system;

  tapDevices = lib.genList (i: {
    name = "tap${toString i}";
    hostIp = "192.0.2.${toString (i * 64 + 1)}";
  }) 4;
  tapNames = map (tap: tap.name) tapDevices;

  # Unit name that networking.interfaces uses for its systemd-networkd files.
  tapUnit = tap: "40-${tap.name}";
  forEachTap = f: lib.listToAttrs (map (tap: lib.nameValuePair tap.name (f tap)) tapDevices);
  forEachTapUnit = f: lib.listToAttrs (map (tap: lib.nameValuePair (tapUnit tap) (f tap)) tapDevices);
in
{
  config = lib.mkIf cfg.dev-test-taps.enable {
    assertions = [
      {
        assertion = config.networking.useNetworkd;
        message = "phip1611.common.system.dev-test-taps requires networking.useNetworkd";
      }
    ]
    # Catch a renamed unit in nixpkgs, which would otherwise silently create
    # separate, incomplete units.
    ++ map (tap: {
      assertion = config.systemd.network.netdevs.${tapUnit tap}.netdevConfig.Kind or null == "tap";
      message = "networking.interfaces no longer generates ${tapUnit tap}.netdev";
    }) tapDevices;

    networking.interfaces = forEachTap (tap: {
      virtual = true;
      # Let VMMs attach without root.
      virtualOwner = config.phip1611.common.user-env.username;
      ipv4.addresses = [
        {
          address = tap.hostIp;
          prefixLength = 26;
        }
      ];
    });

    # Settings that networking.interfaces doesn't offer.
    systemd.network = {
      netdevs = forEachTapUnit (_tap: {
        tapConfig.MultiQueue = true;
      });
      networks = forEachTapUnit (_tap: {
        # A tap has no carrier until a VMM attaches. Keep the address
        # assigned regardless.
        networkConfig.ConfigureWithoutCarrier = true;
        linkConfig.RequiredForOnline = "no";
      });
    };

    networking.networkmanager.unmanaged = tapNames;

    # Let VMs reach each other and the internet. Without an external
    # interface, traffic leaving through any interface is masqueraded, which
    # works with whatever uplink (Wi-Fi, Ethernet) is active.
    networking.nat = {
      enable = true;
      internalInterfaces = tapNames;
    };
  };
}
