package main

import (
	"bytes"
	"encoding/json"
	"strconv"
	"strings"
	"sync"
	"time"
)

const maxBufferedKernelLogs = 250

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
	entries [maxBufferedKernelLogs]bufferedLogEntry
}

var globalLogRing = &logRingBuffer{}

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
	r.seq++
	if r.count < maxBufferedKernelLogs {
		idx := (r.head + r.count) % maxBufferedKernelLogs
		r.entries[idx] = entry
		r.count++
	} else {
		r.entries[r.head] = entry
		r.head = (r.head + 1) % maxBufferedKernelLogs
	}
	r.mu.Unlock()
}

func (r *logRingBuffer) Reset() {
	r.mu.Lock()
	r.seq++
	clear(r.entries[:])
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
	seq := r.seq
	if since > 0 && since == seq {
		r.mu.Unlock()
		b := make([]byte, 0, 48)
		b = append(b, `{"seq":`...)
		b = strconv.AppendUint(b, seq, 10)
		b = append(b, `,"unchanged":true,"logs":[]}`...)
		return b
	}

	logs := make([]bufferedLogEntry, r.count)
	if r.count > 0 {
		first := maxBufferedKernelLogs - r.head
		if first >= r.count {
			copy(logs, r.entries[r.head:r.head+r.count])
		} else {
			copy(logs, r.entries[r.head:])
			copy(logs[first:], r.entries[:r.count-first])
		}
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
