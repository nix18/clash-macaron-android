package main

import (
	"net/netip"
	"testing"
)

func TestParseTunPrefixes(t *testing.T) {
	prefixes := parseTunPrefixes("172.19.0.1/30, fdfe:dcba:9876::1/126")
	if len(prefixes) != 2 {
		t.Fatalf("expected 2 deduplicated prefixes, got %d (%v)", len(prefixes), prefixes)
	}
	wantV4 := netip.MustParsePrefix("172.19.0.0/30")
	wantV6 := netip.MustParsePrefix("fdfe:dcba:9876::/126")
	if prefixes[0] != wantV4 || prefixes[1] != wantV6 {
		t.Fatalf("unexpected prefixes: %v", prefixes)
	}

	custom := parseTunPrefixes("10.88.0.1/30, invalid-entry, 0.0.0.0/0, ::/0")
	if len(custom) != 3 {
		t.Fatalf("expected custom + 2 default prefixes (ignoring /0 & invalid), got %v", custom)
	}
	if custom[0] != netip.MustParsePrefix("10.88.0.0/30") {
		t.Fatalf("expected masked custom prefix first, got %v", custom[0])
	}
}

func TestIsAddressInPrefixesBlocksTunSelfLoop(t *testing.T) {
	prefixes := parseTunPrefixes("172.19.0.1/30,fdfe:dcba:9876::1/126")

	blocked := []string{
		"172.19.0.2:853",
		"172.19.0.1:443",
		"172.19.0.2",
		"[fdfe:dcba:9876::2]:853",
		"[fdfe:dcba:9876::1]:53",
		"fdfe:dcba:9876::2",
		"[fdfe:dcba:9876::2]",
		"[fdfe:dcba:9876::2%tun0]:853",
		"fdfe:dcba:9876::2%tun0",
		"[::ffff:172.19.0.2]:853",
		"::ffff:172.19.0.1",
	}
	for _, addr := range blocked {
		if !isAddressInPrefixes(addr, prefixes) {
			t.Errorf("expected %q to be blocked by TUN self-loop guard", addr)
		}
	}

	allowed := []string{
		"",
		"142.250.1.188:5228",
		"172.19.0.4:443",
		"172.19.0.5:853",
		"192.168.1.1:80",
		"127.0.0.1:7890",
		"[::1]:7890",
		"[2606:4700:4700::1111]:853",
		"[fe80::1%eth0]:853",
		"mtalk.google.com:5228",
	}
	for _, addr := range allowed {
		if isAddressInPrefixes(addr, prefixes) {
			t.Errorf("expected %q to be allowed, but was blocked", addr)
		}
	}
}

func TestIsIPInPrefixesHandlesZoneAndInvalidAddr(t *testing.T) {
	prefixes := parseTunPrefixes("172.19.0.1/30,fdfe:dcba:9876::1/126")

	if isIPInPrefixes(netip.Addr{}, prefixes) {
		t.Fatal("invalid netip.Addr must not match")
	}
	if !isIPInPrefixes(netip.MustParseAddr("fdfe:dcba:9876::2%tun0"), prefixes) {
		t.Fatal("zoned IPv6 inside TUN subnet must be blocked")
	}
	if !isIPInPrefixes(netip.MustParseAddr("::ffff:172.19.0.2"), prefixes) {
		t.Fatal("IPv4-mapped IPv6 inside TUN subnet must be blocked")
	}
	if isIPInPrefixes(netip.MustParseAddr("fe80::1%eth0"), prefixes) {
		t.Fatal("link-local IPv6 outside TUN subnet must be allowed")
	}
}
