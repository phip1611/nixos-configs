{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.common.user-env;
  gnomeEnabled = with config.services; displayManager.gdm.enable && desktopManager.gnome.enable;

  # wpa_supplicant names Wi-Fi Direct group interfaces `p2p-<ifname>-<n>`,
  # such as `p2p-wlp1s0-0`, or `p2p-<n>` if that name is too long [0]. A
  # trailing `*` matches interface name prefixes in nftables [1].
  #
  # [0]: https://git.w1.fi/cgit/hostap/tree/wpa_supplicant/p2p_supplicant.c?h=hostap_2_12#n2667
  # [1]: https://www.netfilter.org/projects/nftables/manpage.html
  wifiDirectInterfaces = "p2p-*";
in
{
  config = lib.mkIf (cfg.enable && gnomeEnabled) {
    assertions = [
      {
        # The firewall rules below use nftables syntax.
        assertion = config.networking.firewall.enable -> config.networking.nftables.enable;
        message = "phip1611.common.user-env with GNOME requires the nftables-based firewall (networking.nftables.enable).";
      }
    ];

    users.users."${cfg.username}".packages = with pkgs; [
      gnome-tweaks
      # This is only a subset of extensions but dash-to-dock
      # is the most important one. However, without further
      # manual out-of-Nix configuration, it doesn't look what I want it to look
      # like.
      gnomeExtensions.dash-to-dock
      # Screen casting via Miracast (e.g. Samsung TVs), Miracast over
      # Infrastructure (MICE), and Chromecast.
      gnome-network-displays
    ];

    # Firewall rules for gnome-network-displays, based on the upstream
    # firewalld zone [2].
    #
    # The sink connects back to the RTSP server for Miracast and MICE.
    networking.firewall.allowedTCPPorts = [ 7236 ];
    # For Miracast over Wi-Fi Direct, NetworkManager runs a DHCP and DNS server
    # on the group interface. NetworkManager accepts this traffic in its own
    # nftables table, but the NixOS firewall still drops it.
    #
    # [2]: https://gitlab.gnome.org/GNOME/gnome-network-displays/-/blob/master/data/P2P-WiFi-Display.xml
    networking.firewall.interfaces.${wifiDirectInterfaces}.allowedUDPPorts = [
      53 # DNS
      67 # DHCP
    ];

    environment.gnome.excludePackages = with pkgs; [
      baobab
      epiphany
      geary
      gnome-calculator
      gnome-characters
      gnome-connections
      gnome-contacts
      gnome-logs
      gnome-maps
      gnome-software
      gnome-system-monitor
      gnome-text-editor
      gnome-tour
      gnome-user-docs
      orca
      simple-scan
      snapshot
      yelp
    ];
  };
}
