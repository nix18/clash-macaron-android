//go:build android && cmfa

package main

import (
	"context"
	"net"
	"sync"
	"time"

	"github.com/metacubex/mihomo/component/iface"
	"github.com/metacubex/mihomo/component/resolver"
	"github.com/metacubex/mihomo/dns"
)

var (
	androidDnsMu        sync.RWMutex
	androidDnsServers   = []string{"223.5.5.5:53", "119.29.29.29:53"}
	defaultResolverOnce sync.Once
)

// installAndroidDefaultResolver configures Go's stdlib net.DefaultResolver to use
// live Android physical DNS servers instead of missing /etc/resolv.conf (127.0.0.1:53).
func installAndroidDefaultResolver() {
	defaultResolverOnce.Do(func() {
		net.DefaultResolver = &net.Resolver{
			PreferGo: true,
			Dial: func(ctx context.Context, network, address string) (net.Conn, error) {
				androidDnsMu.RLock()
				servers := append([]string(nil), androidDnsServers...)
				androidDnsMu.RUnlock()
				if len(servers) == 0 {
					servers = []string{"223.5.5.5:53", "119.29.29.29:53"}
				}
				d := &net.Dialer{Timeout: 4 * time.Second}
				var lastErr error
				for _, srv := range servers {
					conn, err := d.DialContext(ctx, network, srv)
					if err == nil {
						return conn, nil
					}
					lastErr = err
				}
				if lastErr != nil {
					return nil, lastErr
				}
				return d.DialContext(ctx, network, address)
			},
		}
	})
}

func applySystemDns(servers []string) {
	installAndroidDefaultResolver()
	if len(servers) > 0 {
		androidDnsMu.Lock()
		androidDnsServers = append([]string(nil), servers...)
		androidDnsMu.Unlock()
	}
	iface.FlushCache()
	if len(servers) > 0 {
		dns.UpdateSystemDNS(servers)
	}
	dns.FlushCacheWithDefaultResolver()
	resolver.ClearCache()
	resolver.ResetConnection()
}
