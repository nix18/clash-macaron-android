//go:build android && !cmfa

package main

import "github.com/metacubex/mihomo/component/resolver"

func applySystemDns(_ []string) {
	resolver.ClearCache()
	resolver.ResetConnection()
}
