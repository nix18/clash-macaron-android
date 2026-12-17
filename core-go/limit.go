//go:build android

package main

import (
	"errors"
	"os"
	"sync/atomic"
	"syscall"
	"time"
)

const (
	defaultFdThreshold  uint64 = 768
	minFdThreshold      uint64 = 128
	fdCacheWindowNanos  int64  = int64(150 * time.Millisecond)
	fdNearLimitHeadroom uint64 = 32
)

var (
	fdLimitThreshold atomic.Uint64
	fdCachedCount    atomic.Uint64
	fdLastSampleNs   atomic.Int64
)

func initFdLimit() {
	var rlim syscall.Rlimit
	if err := syscall.Getrlimit(syscall.RLIMIT_NOFILE, &rlim); err != nil {
		fdLimitThreshold.Store(defaultFdThreshold)
		return
	}
	cur := uint64(rlim.Cur)
	if cur == 0 {
		fdLimitThreshold.Store(defaultFdThreshold)
		return
	}
	threshold := (cur * 3) / 4
	if threshold < minFdThreshold {
		if cur > 16 {
			threshold = cur - 16
		} else {
			threshold = cur
		}
	}
	fdLimitThreshold.Store(threshold)
}

func countOpenFds() (uint64, error) {
	f, err := os.Open("/proc/self/fd")
	if err != nil {
		return 0, err
	}
	names, readErr := f.Readdirnames(-1)
	_ = f.Close()
	if readErr != nil {
		return 0, readErr
	}
	return uint64(len(names)), nil
}

// allowNewConnection enforces the 75% RLIMIT_NOFILE open-FD guard to prevent
// EMFILE crashes across Go sockets and Android Binder IPC in the :vpn process.
func allowNewConnection() bool {
	threshold := fdLimitThreshold.Load()
	if threshold == 0 {
		initFdLimit()
		threshold = fdLimitThreshold.Load()
		if threshold == 0 {
			return true
		}
	}

	now := time.Now().UnixNano()
	last := fdLastSampleNs.Load()
	cached := fdCachedCount.Load()

	nearLimit := threshold > fdNearLimitHeadroom && cached >= threshold-fdNearLimitHeadroom
	if !nearLimit && last != 0 && now-last < fdCacheWindowNanos {
		return cached < threshold
	}

	count, err := countOpenFds()
	if err != nil {
		if errors.Is(err, syscall.EMFILE) || errors.Is(err, syscall.ENFILE) {
			fdCachedCount.Store(threshold)
			fdLastSampleNs.Store(now)
			return false
		}
		return true
	}

	fdCachedCount.Store(count)
	fdLastSampleNs.Store(now)
	return count < threshold
}
