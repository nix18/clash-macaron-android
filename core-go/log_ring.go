package main

import (
	"bytes"
	"encoding/json"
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
	Seq  uint64             `json:"seq"`
	Logs []bufferedLogEntry `json:"logs"`
}

type logRingBuffer struct {
	mu      sync.Mutex
	seq     uint64
	entries []bufferedLogEntry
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
	if len(r.entries) >= maxBufferedKernelLogs {
		copy(r.entries, r.entries[1:])
		r.entries[len(r.entries)-1] = entry
	} else {
		r.entries = append(r.entries, entry)
	}
	r.mu.Unlock()
}

func (r *logRingBuffer) Reset() {
	r.mu.Lock()
	r.seq++
	r.entries = r.entries[:0]
	r.mu.Unlock()
}

func (r *logRingBuffer) MarshalSnapshotJSON() []byte {
	r.mu.Lock()
	snap := bufferedLogsSnapshot{
		Seq:  r.seq,
		Logs: make([]bufferedLogEntry, len(r.entries)),
	}
	copy(snap.Logs, r.entries)
	r.mu.Unlock()

	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(snap); err != nil {
		return []byte(`{"seq":0,"logs":[]}`)
	}
	return bytes.TrimSpace(buf.Bytes())
}
