//go:build android && cmfa

package main

import "github.com/metacubex/mihomo/dns"

func applySystemDns(servers []string) {
	dns.UpdateSystemDNS(servers)
	dns.FlushCacheWithDefaultResolver()
}
