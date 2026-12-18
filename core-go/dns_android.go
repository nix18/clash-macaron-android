//go:build android && cmfa

package main

import (
	"github.com/metacubex/mihomo/component/iface"
	"github.com/metacubex/mihomo/component/resolver"
	"github.com/metacubex/mihomo/dns"
)

func applySystemDns(servers []string) {
	iface.FlushCache()
	dns.UpdateSystemDNS(servers)
	dns.FlushCacheWithDefaultResolver()
	resolver.ClearCache()
	resolver.ResetConnection()
}
