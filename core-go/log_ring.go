package main

import (
	"bytes"
	"encoding/json"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	defaultBufferedKernelLogs = 250
	minBufferedKernelLogs     = 100
	maxBufferedKernelLogsCap  = 2000
)

type bufferedLogEntry struct {
	Time    string `json:"time"`
	Type    string `json:"type"`
	Payload string `json:"payload"`
}

type bufferedLogsSnapshot struct {
	Seq       uint64             `json:"seq"`
	Unchanged bool               `json:"unchanged"`
	Logs      []bufferedLogEntry `json:"logs"`
}

type logRingBuffer struct {
	mu      sync.Mutex
	seq     uint64
	head    int
	count   int
	cap     int
	entries []bufferedLogEntry
}

var globalLogRing = newLogRingBuffer(defaultBufferedKernelLogs)

func clampLogCapacity(capacity int) int {
	if capacity < minBufferedKernelLogs {
		return minBufferedKernelLogs
	}
	if capacity > maxBufferedKernelLogsCap {
		return maxBufferedKernelLogsCap
	}
	return capacity
}

func newLogRingBuffer(capacity int) *logRingBuffer {
	c := clampLogCapacity(capacity)
	return &logRingBuffer{
		cap:     c,
		entries: make([]bufferedLogEntry, c),
	}
}

func (r *logRingBuffer) ensureInitLocked() {
	if r.cap <= 0 || len(r.entries) != r.cap {
		r.cap = defaultBufferedKernelLogs
		r.entries = make([]bufferedLogEntry, r.cap)
		r.head = 0
		r.count = 0
	}
}

func (r *logRingBuffer) snapshotEntriesLocked() []bufferedLogEntry {
	if r.count <= 0 {
		return nil
	}
	logs := make([]bufferedLogEntry, r.count)
	first := r.cap - r.head
	if first >= r.count {
		copy(logs, r.entries[r.head:r.head+r.count])
	} else {
		copy(logs, r.entries[r.head:])
		copy(logs[first:], r.entries[:r.count-first])
	}
	return logs
}

func (r *logRingBuffer) Capacity() int {
	r.mu.Lock()
	r.ensureInitLocked()
	c := r.cap
	r.mu.Unlock()
	return c
}

func (r *logRingBuffer) SetCapacity(newCapacity int) int {
	target := clampLogCapacity(newCapacity)
	r.mu.Lock()
	r.ensureInitLocked()
	if target == r.cap {
		r.mu.Unlock()
		return target
	}
	ordered := r.snapshotEntriesLocked()
	trimmed := false
	if len(ordered) > target {
		ordered = ordered[len(ordered)-target:]
		trimmed = true
	}
	next := make([]bufferedLogEntry, target)
	copy(next, ordered)
	r.entries = next
	r.cap = target
	r.head = 0
	r.count = len(ordered)
	if trimmed {
		r.seq++
	}
	r.mu.Unlock()
	return target
}

func (r *logRingBuffer) Push(levelType, payload string) {
	trimmed := strings.TrimSpace(payload)
	if trimmed == "" {
		return
	}
	lvl := strings.ToLower(strings.TrimSpace(levelType))
	if lvl == "" {
		lvl = "info"
	}
	entry := bufferedLogEntry{
		Time:    time.Now().Format("15:04:05"),
		Type:    lvl,
		Payload: trimmed,
	}

	r.mu.Lock()
	r.ensureInitLocked()
	r.seq++
	if r.count < r.cap {
		idx := (r.head + r.count) % r.cap
		r.entries[idx] = entry
		r.count++
	} else {
		r.entries[r.head] = entry
		r.head = (r.head + 1) % r.cap
	}
	r.mu.Unlock()
}

func (r *logRingBuffer) Reset() {
	r.mu.Lock()
	r.ensureInitLocked()
	r.seq++
	clear(r.entries)
	r.head = 0
	r.count = 0
	r.mu.Unlock()
}

func (r *logRingBuffer) Seq() uint64 {
	r.mu.Lock()
	seq := r.seq
	r.mu.Unlock()
	return seq
}

func (r *logRingBuffer) MarshalSnapshotJSON() []byte {
	return r.MarshalSnapshotSinceJSON(0)
}

func (r *logRingBuffer) MarshalSnapshotSinceJSON(since uint64) []byte {
	r.mu.Lock()
	r.ensureInitLocked()
	seq := r.seq
	if since > 0 && since == seq {
		r.mu.Unlock()
		b := make([]byte, 0, 48)
		b = append(b, `{"seq":`...)
		b = strconv.AppendUint(b, seq, 10)
		b = append(b, `,"unchanged":true,"logs":[]}`...)
		return b
	}

	logs := r.snapshotEntriesLocked()
	if logs == nil {
		logs = []bufferedLogEntry{}
	}
	r.mu.Unlock()

	snap := bufferedLogsSnapshot{
		Seq:       seq,
		Unchanged: false,
		Logs:      logs,
	}

	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(snap); err != nil {
		return []byte(`{"seq":0,"unchanged":false,"logs":[]}`)
	}
	return bytes.TrimSpace(buf.Bytes())
}
