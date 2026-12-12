{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.phip1611.common.user-env;
  gnomeEnabled = with config.services; displayManager.gdm.enable && desktopManager.gnome.enable;

  # Wi-Fi Direct group interfaces, such as `p2p-wlp1s0-0`. The wildcard syntax
  # differs between the iptables and the nftables firewall backend.
  wifiDirectInterfaces = if config.networking.nftables.enable then "p2p-*" else "p2p-+";

  # Google Cast control channel, opened by the sender.
  castControlPort = 8009;
  # Kernel default of net.ipv4.ip_local_port_range. gnome-network-displays
  # serves the Chromecast stream on a random port from this range.
  ephemeralPorts = "32768:60999";
  # The sender sends a heartbeat every 5 s [1]. Each packet renews the entry,
  # so this only bounds how long a receiver stays allowed after a session.
  castReceiverTimeoutSecs = 60;
  castFirewallCleanup = ''
    iptables -w -D OUTPUT -j cast-output 2>/dev/null || true
    iptables -w -F cast-output 2>/dev/null || true
    iptables -w -X cast-output 2>/dev/null || true
  '';
in
{
  config = lib.mkIf (cfg.enable && gnomeEnabled) {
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
    # firewalld zone [0].
    #
    # The sink connects back to the RTSP server for Miracast and MICE.
    networking.firewall.allowedTCPPorts = [ 7236 ];
    # For Miracast over Wi-Fi Direct, NetworkManager runs a DHCP and DNS server
    # on the group interface. NetworkManager accepts this traffic in its own
    # nftables table, but the NixOS firewall still drops it.
    #
    # [0]: https://gitlab.gnome.org/GNOME/gnome-network-displays/-/blob/master/data/P2P-WiFi-Display.xml
    networking.firewall.interfaces.${wifiDirectInterfaces}.allowedUDPPorts = [
      53 # DNS
      67 # DHCP
    ];
    # For Chromecast, the receiver connects back to fetch the stream. The app
    # doesn't check who connects [2], so only accept hosts that we talk to on
    # the Cast control port. Implemented for the default iptables backend only.
    #
    # [1]: https://gitlab.gnome.org/GNOME/gnome-network-displays/-/blob/0.99.0/src/cc/cc-ctrl.c#L572
    # [2]: https://gitlab.gnome.org/GNOME/gnome-network-displays/-/blob/0.99.0/src/cc/cc-http-server.c#L164
    networking.firewall.extraCommands = lib.mkIf (!config.networking.nftables.enable) ''
      ${castFirewallCleanup}
      iptables -w -N cast-output
      iptables -w -A cast-output -p tcp --dport ${toString castControlPort} \
        -m recent --name cast-receivers --rdest --set
      iptables -w -A OUTPUT -j cast-output
      iptables -w -A nixos-fw -p tcp --dport ${ephemeralPorts} \
        -m recent --name cast-receivers \
        --rcheck --seconds ${toString castReceiverTimeoutSecs} \
        -j nixos-fw-accept
    '';
    networking.firewall.extraStopCommands = lib.mkIf (
      !config.networking.nftables.enable
    ) castFirewallCleanup;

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
