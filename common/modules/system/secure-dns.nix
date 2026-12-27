# Secure DNS: System-wide DNS over HTTPS (DoH) with DNSSEC validation by the
# upstream resolvers.
# Reference: https://nixos.wiki/wiki/Encrypted_DNS
#
# All queries go to the local dnscrypt-proxy only, which forwards them via
# DoH to the resolvers in `server_names`. Trust model:
# - Trusted: these resolvers. They see all queries and validate DNSSEC for
#   us. Nothing local validates DNSSEC, so a lying resolver goes unnoticed.
# - Not trusted: the local network and its DNS server (e.g. from DHCP). It
#   only sees the lookups of `captive-browser` and names below the search
#   domains of its link (e.g. `fritz.box`). NetworkManager sets these from
#   DHCP, systemd-networkd only with `UseDomains=yes`.
# - Fails closed: if no DoH resolver is reachable, lookups fail. There is no
#   fallback to the DNS server of the local network.
#
# Captive portals (e.g. WiFis in airports) usually need the DNS server of the
# local network before login. On machines with NetworkManager, run
# `captive-browser` [0] to log in: it uses the DNS server from DHCP, only for
# its own browser window.
# [0] https://search.nixos.org/options?channel=unstable&show=programs.captive-browser&type=packages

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
  config = lib.mkIf (cfg.enable && cfg.withSecureDns) {
    # Wait for https://github.com/NixOS/nixpkgs/pull/377577 to be resolved
    networking.nameservers = lib.mkForce [ "127.0.0.1" ];

    # Establishes a local DNS proxy that acts as system-wide DNS server. It
    # forwards all queries via DoH to the servers below, which all validate
    # DNSSEC.
    #
    # This works with and without systemd-resolved and systemd-networkd, as well
    # as with or without Tailscale DNS.
    #
    # Some interesting technical background info about DNS resolving on todays
    # Linux systems can be found here:
    # https://tailscale.com/blog/sisyphean-dns-client-linux
    services.dnscrypt-proxy = {
      enable = true;
      # Settings reference:
      # https://github.com/DNSCrypt/dnscrypt-proxy/blob/master/dnscrypt-proxy/example-dnscrypt-proxy.toml
      settings = {
        ipv4_servers = true;
        ipv6_servers = true;
        require_dnssec = true;
        # Maximum log files size in MB
        log_files_max_size = 10;
        # Helpful to check if dnscrypt-proxy is actually used
        query_log.file = "/var/log/dnscrypt-proxy/query.log";
        sources.public-resolvers = {
          urls = [
            "https://raw.githubusercontent.com/DNSCrypt/dnscrypt-resolvers/master/v3/public-resolvers.md"
            "https://download.dnscrypt.info/resolvers-list/v3/public-resolvers.md"
          ];
          cache_file = "/var/cache/dnscrypt-proxy/public-resolvers.md";
          minisign_key = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        };
        # List chosen from [0]. I only include servers/providers that:
        # - provide DNSSEC and DoH
        # - do no filtering and no logging (at least claim so)
        # - have servers in Europe
        #
        # dnscrypt-proxy will sort this by latency but also rotate the DNS
        # servers to improve privacy.
        # [0] https://github.com/DNSCrypt/dnscrypt-resolvers/blob/master/v3/public-resolvers.md
        server_names = [
          "artikel10-doh-ipv4"
          "artikel10-doh-ipv6"

          "dns4all-ipv4"
          "dns4all-ipv6"

          "dnscry.pt-frankfurt-ipv4"
          "dnscry.pt-frankfurt-ipv6"

          "quad9-doh-ip4-port443-nofilter-pri"
          "quad9-doh-ip6-port443-nofilter-pri"
        ]
        ++
          # Specify those as additional backup, when we don't use systemd-resolved.
          # These servers are already baked into systemd-resolved as fallback.
          lib.optionals (!config.services.resolved.enable) [
            "cloudflare"
            "cloudflare-ipv6"
            "google"
            "google-ipv6"
          ];
      };
    };

    services.resolved.settings.Resolve = {
      # Without a routing domain, resolved sends each query to dnscrypt-proxy
      # and to all per-link DNS servers (e.g. from DHCP) in parallel and uses
      # the first answer [0]. "~." makes dnscrypt-proxy the only server for
      # all names. Names below a per-link search domain (e.g. `fritz.box`)
      # still go to the DNS server of that link, as that match is more
      # specific.
      # [0] systemd-resolved.service(8), "PROTOCOLS AND ROUTING"
      Domains = config.networking.search ++ [ "~." ];
      # The upstream resolvers already validate DNSSEC (`require_dnssec`).
      # Validating in resolved on top of that fails for some valid unsigned
      # domains, e.g. "x86.lol" with systemd 262.
      DNSSEC = false;
      # Use DNS over TLS when the fallback servers are used. We only use
      # opportunistic as some shitty ISPs and WiFis might block the DoT port.
      DNSOverTLS = "opportunistic";
      # https://github.com/systemd/systemd/pull/31537
      # DNSOverHTTPS = true;
    };

    programs.captive-browser = lib.mkIf config.networking.networkmanager.enable {
      enable = true;
      # The interface name differs per machine. Without binding, the browser
      # uses the default route, which is the captive network anyway.
      bindInterface = false;
    };
  };
}
