# Persistent multi-queue tap devices (tap0-tap3) for test VMs. One can attach
# a Cloud Hypervisor (or QEMU) VM to them without root or per-run setup, e.g.
# `cloud-hypervisor ... --net tap=tap0,num_queues=4`. Guests use a static IP
# from the tap's subnet, with the tap's address as gateway. They reach the
# host and each other, and on tap0 and tap1 also the internet (NAT).
#
# Each tap gets a /26 of TEST-NET-1 (192.0.2.0/24) [0]. That range is reserved
# for documentation, so no LAN, VPN, or tailnet route clashes with it.
#
# [0]: https://www.rfc-editor.org/rfc/rfc5737

{
  config,
  lib,
  ...
}:

let
  cfg = config.phip1611.common.system;

  tapDevices = [
    {
      name = "tap0";
      hostIp = "192.0.2.1"; # guests: .2-.62
      withInternet = true;
    }
    {
      name = "tap1";
      hostIp = "192.0.2.65"; # guests: .66-.126
      withInternet = true;
    }
    {
      name = "tap2";
      hostIp = "192.0.2.129"; # guests: .130-.190
      withInternet = false;
    }
    {
      name = "tap3";
      hostIp = "192.0.2.193"; # guests: .194-.254
      withInternet = false;
    }
  ];
  tapNames = map (tap: tap.name) tapDevices;
  internetTapNames = map (tap: tap.name) (lib.filter (tap: tap.withInternet) tapDevices);

  # Unit name that networking.interfaces uses for its systemd-networkd files.
  # nixpkgs hardcodes the "40-" prefix. We must use the same name to extend
  # these units instead of creating separate ones.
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
      {
        # Otherwise, the host forwards the traffic of the taps without
        # internet as well, just without NAT. filterForward requires the
        # nftables firewall, which nixpkgs already asserts.
        assertion = config.networking.firewall.filterForward;
        message = "phip1611.common.system.dev-test-taps requires networking.firewall.filterForward";
      }
    ]
    # Catch a renamed unit in nixpkgs, which would otherwise silently create
    # separate, incomplete units. networking.interfaces only generates these
    # units with networkd. Without it, the assertion above already fails.
    ++ lib.optionals config.networking.useNetworkd (
      map (tap: {
        assertion = config.systemd.network.netdevs.${tapUnit tap}.netdevConfig.Kind or null == "tap";
        message = "networking.interfaces no longer generates ${tapUnit tap}.netdev";
      }) tapDevices
    );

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

    # Let VMs on the taps with internet reach the internet. Without an
    # external interface, traffic leaving through any interface is
    # masqueraded, which works with whatever uplink (Wi-Fi, Ethernet) is
    # active. The NAT module also allows the forwarded traffic from these
    # taps. For the other taps, `filterForward` drops all forwarded traffic
    # except to other taps (see below).
    networking.nat = {
      enable = true;
      internalInterfaces = internetTapNames;
    };
    # Let all VMs reach each other, also those on taps without internet.
    networking.firewall.extraForwardRules =
      let
        tapSet = lib.concatMapStringsSep ", " (name: ''"${name}"'') tapNames;
      in
      ''
        iifname { ${tapSet} } oifname { ${tapSet} } accept
      '';
  };
}
