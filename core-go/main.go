//go:build android

package main

/*
#include <stdlib.h>
#include "jni_bridge.h"
*/
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
	"unsafe"

	"github.com/metacubex/mihomo/component/dialer"
	"github.com/metacubex/mihomo/component/process"
	"github.com/metacubex/mihomo/component/resolver"
	"github.com/metacubex/mihomo/config"
	"github.com/metacubex/mihomo/constant"
	"github.com/metacubex/mihomo/dns"
	"github.com/metacubex/mihomo/hub"
	"github.com/metacubex/mihomo/hub/executor"
	"github.com/metacubex/mihomo/hub/route"
	"github.com/metacubex/mihomo/listener"
	LC "github.com/metacubex/mihomo/listener/config"
	mlog "github.com/metacubex/mihomo/log"
	"github.com/metacubex/mihomo/tunnel"
	"github.com/metacubex/mihomo/tunnel/statistic"
	"golang.org/x/sync/semaphore"
)

const (
	goMemLimitBytes       = 36 << 20
	goGCPercent           = 20
	maxCallbackConcurrent = 4
	postStartGcDelay      = 1200 * time.Millisecond
)

var (
	errTooManyOpenFiles = errors.New("open file descriptor limit guard (75% RLIMIT_NOFILE) reached")
	errTunSelfLoop      = errors.New("refusing self-loop dial into TUN subnet")

	hooksOnce   sync.Once
	logRingOnce sync.Once
	tunMu       sync.Mutex
	activeTun   atomic.Pointer[runningTun]

	udsMu               sync.Mutex
	activeUdsGateway    *authUdsGateway
	activeInnerSockPath string

	postStartGcMu    sync.Mutex
	postStartGcTimer *time.Timer
)

func init() {
	coreStatsProvider = collectMihomoCoreStats
	proxyAddrsProvider = collectMihomoProxyAddrs
	patchConfigsProvider = applyMihomoConfigPatch
}

func applyMihomoConfigPatch(body []byte) (int, []byte) {
	var patch struct {
		Mode          *string `json:"mode"`
		LogLevel      *string `json:"log-level"`
		LogMaxEntries *int    `json:"log-max-entries"`
		AllowLan      *bool   `json:"allow-lan"`
		BindAddress   *string `json:"bind-address"`
		MixedPort     *int    `json:"mixed-port"`
		IPv6          *bool   `json:"ipv6"`
	}
	if len(body) == 0 {
		return 204, nil
	}
	if err := json.Unmarshal(body, &patch); err != nil {
		return 400, []byte(`{"message":"Body invalid"}`)
	}
	var parsedMode *tunnel.TunnelMode
	if patch.Mode != nil {
		raw := strings.ToLower(strings.TrimSpace(*patch.Mode))
		mode, ok := tunnel.ModeMapping[raw]
		if !ok {
			return 400, []byte(`{"message":"Invalid mode"}`)
		}
		parsedMode = &mode
	}
	var parsedLevel *mlog.LogLevel
	if patch.LogLevel != nil {
		var lvl mlog.LogLevel
		switch strings.ToLower(strings.TrimSpace(*patch.LogLevel)) {
		case "debug":
			lvl = mlog.DEBUG
		case "info":
			lvl = mlog.INFO
		case "warning", "warn":
			lvl = mlog.WARNING
		case "error", "err":
			lvl = mlog.ERROR
		case "silent":
			lvl = mlog.SILENT
		default:
			return 400, []byte(`{"message":"Invalid log-level"}`)
		}
		parsedLevel = &lvl
	}
	if patch.LogMaxEntries != nil && *patch.LogMaxEntries <= 0 {
		return 400, []byte(`{"message":"Invalid log-max-entries"}`)
	}
	if parsedMode != nil {
		tunnel.SetMode(*parsedMode)
		globalLogRing.Push("info", fmt.Sprintf("Outbound mode switched to %s", parsedMode.String()))
	}
	if parsedLevel != nil {
		mlog.SetLevel(*parsedLevel)
		globalLogRing.Push("info", fmt.Sprintf("Log level switched to %s", parsedLevel.String()))
	}
	if patch.LogMaxEntries != nil {
		globalLogRing.SetCapacity(*patch.LogMaxEntries)
	}
	if patch.AllowLan != nil {
		listener.SetAllowLan(*patch.AllowLan)
	}
	if patch.BindAddress != nil {
		listener.SetBindAddress(*patch.BindAddress)
	}
	if patch.MixedPort != nil && *patch.MixedPort > 0 && *patch.MixedPort <= 65535 {
		listener.ReCreateMixed(*patch.MixedPort, tunnel.Tunnel)
	} else if patch.AllowLan != nil || patch.BindAddress != nil {
		ports := listener.GetPorts()
		if ports.MixedPort > 0 {
			listener.ReCreateMixed(ports.MixedPort, tunnel.Tunnel)
		}
	}
	if patch.IPv6 != nil {
		resolver.DisableIPv6 = !*patch.IPv6
	}
	return 204, nil
}

func collectMihomoCoreStats() coreStatsSnapshot {
	up, down := statistic.DefaultManager.Now()
	conns := 0
	statistic.DefaultManager.Range(func(_ statistic.Tracker) bool {
		conns++
		return true
	})
	var ms runtime.MemStats
	runtime.ReadMemStats(&ms)
	return coreStatsSnapshot{
		Up:     up,
		Down:   down,
		Conns:  conns,
		Inuse:  ms.HeapInuse + ms.StackInuse,
		LogSeq: globalLogRing.Seq(),
	}
}

func collectMihomoProxyAddrs() map[string]string {
	proxies := tunnel.Proxies()
	providers := tunnel.Providers()
	addrs := make(map[string]string, len(proxies))
	for name, proxy := range proxies {
		if proxy == nil {
			continue
		}
		if addr := strings.TrimSpace(proxy.Addr()); addr != "" {
			addrs[name] = addr
		}
	}
	for _, pd := range providers {
		if pd == nil {
			continue
		}
		for _, proxy := range pd.Proxies() {
			if proxy == nil {
				continue
			}
			name := proxy.Name()
			if name == "" {
				continue
			}
			if _, exists := addrs[name]; exists {
				continue
			}
			if addr := strings.TrimSpace(proxy.Addr()); addr != "" {
				addrs[name] = addr
			}
		}
	}
	return addrs
}

func schedulePostStartGc() {
	postStartGcMu.Lock()
	if postStartGcTimer != nil {
		postStartGcTimer.Stop()
	}
	var timer *time.Timer
	timer = time.AfterFunc(postStartGcDelay, func() {
		postStartGcMu.Lock()
		if postStartGcTimer == timer {
			postStartGcTimer = nil
		}
		postStartGcMu.Unlock()
		runtime.GC()
		debug.FreeOSMemory()
	})
	postStartGcTimer = timer
	postStartGcMu.Unlock()
}

func cancelPostStartGc() {
	postStartGcMu.Lock()
	if postStartGcTimer != nil {
		postStartGcTimer.Stop()
		postStartGcTimer = nil
	}
	postStartGcMu.Unlock()
}

type runningTun struct {
	closer      io.Closer
	handle      unsafe.Pointer
	closed      bool
	limit       *semaphore.Weighted
	tunPrefixes []netip.Prefix
}

func isLoopbackAddress(address string) bool {
	if address == "" {
		return false
	}
	host := address
	if h, _, err := net.SplitHostPort(address); err == nil {
		host = h
	}
	ip, err := netip.ParseAddr(host)
	return err == nil && ip.Unmap().IsLoopback()
}

func (t *runningTun) socketHook(network, address string, conn syscall.RawConn) error {
	if strings.HasPrefix(network, "unix") {
		return nil
	}
	if isAddressInPrefixes(address, t.tunPrefixes) {
		return errTunSelfLoop
	}
	if !allowNewConnection() {
		return errTooManyOpenFiles
	}
	if isLoopbackAddress(address) {
		return nil
	}
	if err := t.limit.Acquire(context.Background(), 1); err != nil {
		return err
	}
	defer t.limit.Release(1)

	if t.closed {
		return errors.New("tun stopped")
	}

	var protectErr error
	ctrlErr := conn.Control(func(fd uintptr) {
		if C.jni_protect_socket(t.handle, C.int(fd)) == 0 {
			protectErr = errors.New("VpnService.protect returned false")
		}
	})
	if ctrlErr != nil {
		return ctrlErr
	}
	return protectErr
}

func (t *runningTun) resolvePackageName(metadata *constant.Metadata) (string, error) {
	if metadata == nil || !metadata.SrcIP.IsValid() || !metadata.DstIP.IsValid() {
		return "", process.ErrNotFound
	}

	var proto C.int
	switch metadata.NetWork {
	case constant.TCP:
		proto = syscall.IPPROTO_TCP
	case constant.UDP:
		proto = syscall.IPPROTO_UDP
	default:
		return "", process.ErrInvalidNetwork
	}

	if err := t.limit.Acquire(context.Background(), 1); err != nil {
		return "", err
	}
	defer t.limit.Release(1)

	if t.closed {
		return "", process.ErrNotFound
	}

	cSrc := C.CString(metadata.SrcIP.Unmap().String())
	cDst := C.CString(metadata.DstIP.Unmap().String())
	defer C.free(unsafe.Pointer(cSrc))
	defer C.free(unsafe.Pointer(cDst))

	cPkg := C.jni_resolve_process_name(
		t.handle,
		proto,
		cSrc,
		C.int(metadata.SrcPort),
		cDst,
		C.int(metadata.DstPort),
	)
	if cPkg == nil {
		return "", process.ErrNotFound
	}
	pkg := C.GoString(cPkg)
	C.free(unsafe.Pointer(cPkg))
	if pkg == "" {
		return "", process.ErrNotFound
	}
	return pkg, nil
}

// installStaticHooks registers process-wide Mihomo socket and package-name hooks
// exactly once so Mihomo dialers/tunnel workers never race with TUN start/stop.
func installStaticHooks() {
	hooksOnce.Do(func() {
		dialer.DefaultSocketHook = func(network, address string, conn syscall.RawConn) error {
			if rt := activeTun.Load(); rt != nil {
				return rt.socketHook(network, address, conn)
			}
			return nil
		}
		process.DefaultPackageNameResolver = func(metadata *constant.Metadata) (string, error) {
			if rt := activeTun.Load(); rt != nil {
				return rt.resolvePackageName(metadata)
			}
			return "", process.ErrNotFound
		}
	})
}

func (t *runningTun) close() {
	_ = t.limit.Acquire(context.Background(), maxCallbackConcurrent)
	defer t.limit.Release(maxCallbackConcurrent)

	t.closed = true

	if t.closer != nil {
		_ = t.closer.Close()
		t.closer = nil
	}

	if t.handle != nil {
		C.jni_delete_global_ref(t.handle)
		t.handle = nil
	}
}

func stopTunLocked() {
	if rt := activeTun.Swap(nil); rt != nil {
		rt.close()
	}
}

func stopUdsGatewayLocked() {
	if activeUdsGateway != nil {
		_ = activeUdsGateway.Close()
		activeUdsGateway = nil
	}
	if activeInnerSockPath != "" {
		_ = os.Remove(activeInnerSockPath)
		activeInnerSockPath = ""
	}
}

func startKernelLogCollector() {
	logRingOnce.Do(func() {
		sub := mlog.Subscribe()
		go func() {
			for ev := range sub {
				// Always record INFO/WARNING/ERROR logs; include DEBUG when configured.
				if ev.LogLevel == mlog.DEBUG && mlog.Level() != mlog.DEBUG {
					continue
				}
				globalLogRing.Push(ev.Type(), ev.Payload)
			}
		}()
	})
}

//export goInit
func goInit(cHomeDir *C.char) *C.char {
	homeDir := strings.TrimSpace(C.GoString(cHomeDir))
	if homeDir == "" {
		return C.CString("homeDir is empty")
	}
	if err := os.MkdirAll(homeDir, 0o700); err != nil {
		return C.CString(fmt.Sprintf("mkdir homeDir failed: %v", err))
	}

	constant.SetHomeDir(homeDir)
	debug.SetMemoryLimit(goMemLimitBytes)
	debug.SetGCPercent(goGCPercent)
	initFdLimit()
	installStaticHooks()
	startKernelLogCollector()

	return C.CString("")
}

//export goStartCore
func goStartCore(configData unsafe.Pointer, configLen C.int, cUnixSockPath *C.char, cSecret *C.char) *C.char {
	var configBytes []byte
	if configData != nil && configLen > 0 {
		configBytes = C.GoBytes(configData, configLen)
	}
	sockPath := strings.TrimSpace(C.GoString(cUnixSockPath))
	secret := C.GoString(cSecret)

	udsMu.Lock()
	defer udsMu.Unlock()

	stopUdsGatewayLocked()

	var innerSockPath string
	if sockPath != "" {
		sockDir := filepath.Dir(sockPath)
		if err := os.MkdirAll(sockDir, 0o700); err != nil {
			return C.CString(fmt.Sprintf("mkdir unix socket dir failed: %v", err))
		}
		_ = os.Chmod(sockDir, 0o700)
		innerSockPath = filepath.Join(sockDir, ".mihomo-inner.sock")
		_ = os.Remove(sockPath)
		_ = os.Remove(innerSockPath)
	}

	opts := []hub.Option{
		hub.WithExternalController(""),
		hub.WithExternalControllerUnix(innerSockPath),
		hub.WithSecret(secret),
		func(cfg *config.Config) {
			// Android TUN is attached via VpnService fd in nativeStartTun, not root /dev/net/tun.
			cfg.General.Tun.Enable = false
			cfg.General.Tun.AutoRoute = false
			cfg.General.Tun.AutoDetectInterface = false
			// Disable root-only / redundant legacy inbound ports on Android (mixed-port handles HTTP+SOCKS5).
			cfg.General.Port = 0
			cfg.General.SocksPort = 0
			cfg.General.RedirPort = 0
			cfg.General.TProxyPort = 0
			// Enforce mobile RAM safeguards regardless of profile YAML overrides.
			cfg.General.GeoAutoUpdate = false
			cfg.General.GeodataMode = false
			cfg.General.GeodataLoader = "memconservative"
			if cfg.General.FindProcessMode == process.FindProcessAlways {
				cfg.General.FindProcessMode = process.FindProcessStrict
			}
			// Disable all other controller endpoints and external UI hooks so
			// the authenticated UDS gateway is the sole control plane.
			cfg.Controller.ExternalControllerTLS = ""
			cfg.Controller.ExternalControllerPipe = ""
			cfg.Controller.ExternalDohServer = ""
			cfg.Controller.ExternalUI = ""
			cfg.Controller.ExternalUIURL = ""
			cfg.Controller.ExternalUIName = ""
		},
	}

	err := hub.Parse(configBytes, opts...)
	configBytes = nil
	if err != nil {
		if innerSockPath != "" {
			_ = os.Remove(innerSockPath)
		}
		return C.CString(err.Error())
	}
	globalLogRing.Push("info", fmt.Sprintf("Mihomo core %s started (mode=%s)", constant.Version, tunnel.Mode().String()))

	if sockPath != "" {
		waitForInnerSocket(innerSockPath, 400*time.Millisecond)
		gw, err := startAuthUdsGateway(sockPath, innerSockPath, secret)
		if err != nil {
			route.ReCreateServer(&route.Config{})
			_ = os.Remove(innerSockPath)
			return C.CString(err.Error())
		}
		activeUdsGateway = gw
		activeInnerSockPath = innerSockPath
	}

	schedulePostStartGc()
	return C.CString("")
}

//export goStartTun
func goStartTun(tunFd C.int, cStack *C.char, cGateway *C.char, cDns *C.char, handle unsafe.Pointer) *C.char {
	installStaticHooks()

	tunMu.Lock()
	defer tunMu.Unlock()

	stopTunLocked()

	fd := int(tunFd)
	stack := C.GoString(cStack)
	gateway := C.GoString(cGateway)
	dns := C.GoString(cDns)

	rt := &runningTun{
		handle:      handle,
		limit:       semaphore.NewWeighted(maxCallbackConcurrent),
		tunPrefixes: parseTunPrefixes(gateway),
	}

	activeTun.Store(rt)

	closer, err := StartTun(fd, stack, gateway, dns)
	if err != nil {
		activeTun.CompareAndSwap(rt, nil)
		rt.close()
		// CRITICAL android_fdsan contract: StartTun leaves `fd` open on failure,
		// so close it exactly once here.
		if fd > 0 {
			_ = syscall.Close(fd)
		}
		return C.CString(err.Error())
	}

	rt.closer = closer
	globalLogRing.Push("info", fmt.Sprintf("Android TUN attached (stack=%s, gateway=%s)", stack, gateway))
	schedulePostStartGc()
	return C.CString("")
}

//export goStopTun
func goStopTun() {
	tunMu.Lock()
	defer tunMu.Unlock()
	stopTunLocked()
}

//export goStopCore
func goStopCore() {
	cancelPostStartGc()

	tunMu.Lock()
	stopTunLocked()
	tunMu.Unlock()

	udsMu.Lock()
	stopUdsGatewayLocked()
	udsMu.Unlock()

	// Tear down Mihomo's inner REST/UDS server, all inbound proxy listeners
	// (such as mixed-port 7890), DNS listener, and executor state on disconnect.
	route.ReCreateServer(&route.Config{})
	listener.PatchInboundListeners(nil, tunnel.Tunnel, true)
	listener.ReCreateHTTP(0, tunnel.Tunnel)
	listener.ReCreateSocks(0, tunnel.Tunnel)
	listener.ReCreateRedir(0, tunnel.Tunnel)
	listener.ReCreateTProxy(0, tunnel.Tunnel)
	listener.ReCreateMixed(0, tunnel.Tunnel)
	listener.ReCreateShadowSocks("", tunnel.Tunnel)
	listener.ReCreateVmess("", tunnel.Tunnel)
	listener.ReCreateTuic(LC.TuicServer{}, tunnel.Tunnel)
	listener.PatchTunnel(nil, tunnel.Tunnel)
	dns.ReCreateServer("", nil, nil)
	executor.Shutdown()

	if snapshot := statistic.DefaultManager.Snapshot(); snapshot != nil {
		for _, info := range snapshot.Connections {
			if tracker := statistic.DefaultManager.Get(info.UUID.String()); tracker != nil {
				_ = tracker.Close()
			}
		}
	}
	statistic.DefaultManager.ResetStatistic()

	runtime.GC()
	debug.FreeOSMemory()
}

//export goUpdateDns
func goUpdateDns(cDnsCsv *C.char) {
	raw := strings.TrimSpace(C.GoString(cDnsCsv))
	var servers []string
	if raw != "" {
		for _, entry := range strings.Split(raw, ",") {
			entry = strings.TrimSpace(entry)
			if entry == "" {
				continue
			}
			if _, _, err := net.SplitHostPort(entry); err != nil {
				entry = net.JoinHostPort(entry, "53")
			}
			servers = append(servers, entry)
		}
	}
	applySystemDns(servers)
}

//export goGetTrafficStats
func goGetTrafficStats(
	upNow *C.int64_t,
	downNow *C.int64_t,
	upTotal *C.int64_t,
	downTotal *C.int64_t,
) {
	up, down := statistic.DefaultManager.Now()
	tUp, tDown := statistic.DefaultManager.Total()
	if upNow != nil {
		*upNow = C.int64_t(up)
	}
	if downNow != nil {
		*downNow = C.int64_t(down)
	}
	if upTotal != nil {
		*upTotal = C.int64_t(tUp)
	}
	if downTotal != nil {
		*downTotal = C.int64_t(tDown)
	}
}

//export goGetMode
func goGetMode() *C.char {
	return C.CString(tunnel.Mode().String())
}

//export goSetMode
func goSetMode(cMode *C.char) *C.char {
	raw := strings.ToLower(strings.TrimSpace(C.GoString(cMode)))
	mode, ok := tunnel.ModeMapping[raw]
	if !ok {
		return C.CString(fmt.Sprintf("invalid mode %q", raw))
	}
	tunnel.SetMode(mode)
	globalLogRing.Push("info", fmt.Sprintf("Outbound mode switched to %s", mode.String()))
	return C.CString("")
}

//export goForceGc
func goForceGc() {
	runtime.GC()
	debug.FreeOSMemory()
}

//export goVersion
func goVersion() *C.char {
	return C.CString(constant.Version)
}

func main() {}
