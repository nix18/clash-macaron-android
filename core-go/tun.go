//go:build android

package main

import (
	"fmt"
	"io"
	"net"
	"net/netip"
	"strings"
	"syscall"

	"github.com/metacubex/mihomo/component/proxydialer"
	C "github.com/metacubex/mihomo/constant"
	P "github.com/metacubex/mihomo/constant/provider"
	LC "github.com/metacubex/mihomo/listener/config"
	"github.com/metacubex/mihomo/listener/sing_tun"
	"github.com/metacubex/mihomo/tunnel"
)

// buildTunOptions validates stack, gateway prefixes, and DNS hijack entries
// BEFORE duplicating the TUN file descriptor so invalid options can never leak
// a duplicated descriptor.
func buildTunOptions(stack, gateway, dns string) (LC.Tun, error) {
	stackName := strings.ToLower(strings.TrimSpace(stack))
	tunStack := C.TunGvisor
	if stackName != "" {
		mapped, ok := C.StackTypeMapping[stackName]
		if !ok {
			return LC.Tun{}, fmt.Errorf("invalid tun stack %q", stack)
		}
		tunStack = mapped
	}

	var prefix4 []netip.Prefix
	var prefix6 []netip.Prefix
	for _, raw := range strings.Split(gateway, ",") {
		raw = strings.TrimSpace(raw)
		if raw == "" {
			continue
		}
		prefix, err := netip.ParsePrefix(raw)
		if err != nil {
			return LC.Tun{}, fmt.Errorf("invalid tun gateway prefix %q: %w", raw, err)
		}
		if prefix.Bits() <= 0 {
			return LC.Tun{}, fmt.Errorf("invalid tun gateway prefix length %q", raw)
		}
		if prefix.Addr().Is4() {
			prefix4 = append(prefix4, prefix)
		} else {
			prefix6 = append(prefix6, prefix)
		}
	}
	if len(prefix4) == 0 && len(prefix6) == 0 {
		return LC.Tun{}, fmt.Errorf("at least one tun gateway prefix is required")
	}

	var dnsHijack []string
	seenDns := make(map[string]struct{})
	for _, raw := range strings.Split(dns, ",") {
		raw = strings.TrimSpace(raw)
		if raw == "" {
			continue
		}
		candidate := raw
		if strings.EqualFold(candidate, "any") || strings.EqualFold(candidate, "any:53") {
			candidate = "0.0.0.0:53"
		} else if _, err := netip.ParseAddrPort(candidate); err != nil {
			candidate = net.JoinHostPort(raw, "53")
			if _, err2 := netip.ParseAddrPort(candidate); err2 != nil {
				return LC.Tun{}, fmt.Errorf("invalid tun dns address %q: %w", raw, err2)
			}
		}
		if _, exists := seenDns[candidate]; !exists {
			seenDns[candidate] = struct{}{}
			dnsHijack = append(dnsHijack, candidate)
		}
	}

	return LC.Tun{
		Enable:              true,
		Device:              sing_tun.InterfaceName,
		Stack:               tunStack,
		DNSHijack:           dnsHijack,
		AutoRoute:           false,
		AutoDetectInterface: false,
		Inet4Address:        prefix4,
		Inet6Address:        prefix6,
		MTU:                 1500,
	}, nil
}

// tunInnerTunnel preserves every tunnel interface implemented by Mihomo's
// global tunnel.Tunnel (C.Tunnel, provider.Tunnel, and proxydialer.Tunnel).
// sing_tun.New performs an unchecked type assertion `tunnel.(P.Tunnel)`, so
// embedding only C.Tunnel would panic at runtime when starting Android TUN.
type tunInnerTunnel interface {
	proxydialer.Tunnel
	P.Tunnel
}

// tunLoopGuardTunnel drops any non-hijacked TCP/UDP traffic targeting the TUN
// interface subnet before it enters Mihomo's routing table. Port-53 DNS is
// hijacked earlier inside sing_tun.ListenerHandler before reaching C.Tunnel,
// while DoT/DoQ (:853) or other probes to 172.19.0.2 / fdfe:dcba:9876::2 are
// rejected immediately across RULE, GLOBAL, and DIRECT modes (including
// unconnected UDP packets that bypass Dialer.Control remote address checks).
type tunLoopGuardTunnel struct {
	tunInnerTunnel
	tunPrefixes []netip.Prefix
}

var (
	_ C.Tunnel           = (*tunLoopGuardTunnel)(nil)
	_ P.Tunnel           = (*tunLoopGuardTunnel)(nil)
	_ proxydialer.Tunnel = (*tunLoopGuardTunnel)(nil)
)

func (g *tunLoopGuardTunnel) HandleTCPConn(conn net.Conn, metadata *C.Metadata) {
	if metadata != nil && isIPInPrefixes(metadata.DstIP, g.tunPrefixes) {
		if conn != nil {
			_ = conn.Close()
		}
		return
	}
	g.tunInnerTunnel.HandleTCPConn(conn, metadata)
}

func (g *tunLoopGuardTunnel) HandleUDPPacket(packet C.UDPPacket, metadata *C.Metadata) {
	if metadata != nil && isIPInPrefixes(metadata.DstIP, g.tunPrefixes) {
		if packet != nil {
			packet.Drop()
		}
		return
	}
	g.tunInnerTunnel.HandleUDPPacket(packet, metadata)
}

// StartTun attaches a sing-tun listener to an existing Android VpnService TUN
// file descriptor.
//
// FD ownership contract (android_fdsan safe):
//   - On error: the caller still exclusively owns `fd` and MUST close it once.
//   - On success: StartTun closes the original `fd` after duplicating it for
//     sing-tun, and closing the returned io.Closer closes the duplicated fd.
func StartTun(fd int, stack, gateway, dns string) (io.Closer, error) {
	if fd <= 0 {
		return nil, fmt.Errorf("invalid tun fd: %d", fd)
	}

	// Validate all TUN options strictly BEFORE syscall.Dup(fd) so invalid
	// parameters never allocate or leak a duplicated descriptor.
	options, err := buildTunOptions(stack, gateway, dns)
	if err != nil {
		return nil, err
	}

	// Duplicate fd before passing to sing_tun.New so that on any internal
	// sing_tun.New failure (where Listener.Close closes dupFd), the caller's
	// original `fd` remains open for deterministic single-close cleanup.
	dupFd, err := syscall.Dup(fd)
	if err != nil {
		return nil, fmt.Errorf("dup tun fd failed: %w", err)
	}
	options.FileDescriptor = dupFd

	guardedTunnel := &tunLoopGuardTunnel{
		tunInnerTunnel: tunnel.Tunnel,
		tunPrefixes:    parseTunPrefixes(gateway),
	}
	listener, err := sing_tun.New(options, guardedTunnel)
	if err != nil {
		return nil, fmt.Errorf("sing_tun.New failed: %w", err)
	}

	// sing_tun now owns dupFd; release the caller's original descriptor once.
	_ = syscall.Close(fd)
	return listener, nil
}
