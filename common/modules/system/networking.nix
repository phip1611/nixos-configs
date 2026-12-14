{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.common.system;
in
{
  config = lib.mkIf cfg.enable {
    # Improve network analysis.
    networking.firewall.allowPing = true;
    networking.firewall.rejectPackets = true;

    networking.firewall.allowedTCPPorts = [
      1337 # for misc fun stuff
      5201 # iperf3
    ];

    # Use the nftables-based firewall: one ruleset that is checked at build
    # time and loaded atomically, instead of a script of iptables commands.
    networking.nftables.enable = true;
    # Drop forwarded traffic unless a module allows it explicitly via
    # `networking.firewall.extraForwardRules`. Otherwise, any neighbor could
    # route through this host once something enables IP forwarding.
    networking.firewall.filterForward = true;
    # Rootful Docker forwards container traffic through the host. Its own
    # iptables rules can't override the drop above. docker0 is the default
    # bridge, and br-* covers user-defined networks (e.g. Docker Compose).
    networking.firewall.extraForwardRules = lib.mkIf config.virtualisation.docker.enable ''
      iifname "docker0" accept
      iifname "br-*" accept
    '';

    # Use a different MAC address per Wi-Fi network, so that networks and
    # their operators can't track the machine across locations. Unlike
    # "stable", the address is derived from the SSID, not from the connection
    # profile. It stays the same when I forget and re-add a network, so DHCP
    # reservations keep working.
    networking.networkmanager.wifi.macAddress = "stable-ssid";

    # Recommended by the docs. Also, I had so often trouble with a failing
    # wait-online service, although everything was operating properly.
    # Therefore, lets deactivate it.
    systemd.network.wait-online.enable = !config.networking.networkmanager.enable;

    # Apply the `networking.*` options to systemd-networkd.
    # This is a more modern implementation and likely soon the default.
    networking.useNetworkd = true;
  };
}
