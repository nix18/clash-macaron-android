package main

import (
	"net"
	"net/netip"
	"strings"
)

// Default Android VpnService TUN interface subnets (matching ClashVpnService.kt).
// Traffic or outbound dials targeting these subnets (outside port-53 DNS hijack)
// MUST be refused: Android's netd sends opportunistic Private DNS (DoT :853)
// probes to the TUN DNS IP (172.19.0.2 / fdfe:dcba:9876::2); VpnService.protect()
// only exempts VPN policy routing (fwmark) and cannot bypass the connected
// interface route on tun0, so dialing those IPs re-enters tun0 in an infinite
// self-loop.
var defaultTunLoopGuardPrefixes = []netip.Prefix{
	netip.MustParsePrefix("172.19.0.0/30"),
	netip.MustParsePrefix("fdfe:dcba:9876::/126"),
}

// parseTunPrefixes extracts masked prefixes from the comma-separated TUN
// gateway list and appends the default Android TUN subnets without duplicates.
func parseTunPrefixes(gateway string) []netip.Prefix {
	out := make([]netip.Prefix, 0, len(defaultTunLoopGuardPrefixes)+2)
	seen := make(map[netip.Prefix]struct{}, len(defaultTunLoopGuardPrefixes)+2)
	appendUnique := func(p netip.Prefix) {
		p = p.Masked()
		if !p.IsValid() || p.Bits() <= 0 {
			return
		}
		if _, exists := seen[p]; exists {
			return
		}
		seen[p] = struct{}{}
		out = append(out, p)
	}

	for _, raw := range strings.Split(gateway, ",") {
		raw = strings.TrimSpace(raw)
		if raw == "" {
			continue
		}
		if p, err := netip.ParsePrefix(raw); err == nil {
			appendUnique(p)
		}
	}
	for _, p := range defaultTunLoopGuardPrefixes {
		appendUnique(p)
	}
	return out
}

// isIPInPrefixes returns true when ip (stripping any IPv6 zone identifier and
// unmapping IPv4-mapped IPv6 addresses) falls inside any guarded prefix.
func isIPInPrefixes(ip netip.Addr, prefixes []netip.Prefix) bool {
	if !ip.IsValid() || len(prefixes) == 0 {
		return false
	}
	ip = ip.WithZone("").Unmap()
	for _, prefix := range prefixes {
		if prefix.Contains(ip) {
			return true
		}
	}
	return false
}

// isAddressInPrefixes returns true when the target host (bare IP or host:port,
// including zoned IPv6 and IPv4-mapped IPv6 addresses) falls inside any of the
// guarded prefixes.
func isAddressInPrefixes(address string, prefixes []netip.Prefix) bool {
	if address == "" || len(prefixes) == 0 {
		return false
	}
	host := strings.TrimSpace(address)
	if h, _, err := net.SplitHostPort(host); err == nil {
		host = h
	} else if strings.HasPrefix(host, "[") && strings.HasSuffix(host, "]") {
		host = host[1 : len(host)-1]
	}
	ip, err := netip.ParseAddr(host)
	if err != nil {
		return false
	}
	return isIPInPrefixes(ip, prefixes)
}
