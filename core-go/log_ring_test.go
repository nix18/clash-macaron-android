package main

import (
	"encoding/json"
	"fmt"
	"testing"
)

func TestLogRingBufferResizePreservesOrderAndClamps(t *testing.T) {
	ring := newLogRingBuffer(10)
	if got := ring.Capacity(); got != minBufferedKernelLogs {
		t.Fatalf("expected clamped min capacity %d, got %d", minBufferedKernelLogs, got)
	}

	for i := 0; i < 130; i++ {
		ring.Push("debug", fmt.Sprintf("msg-%03d", i))
	}

	var snap bufferedLogsSnapshot
	if err := json.Unmarshal(ring.MarshalSnapshotSinceJSON(0), &snap); err != nil {
		t.Fatalf("unmarshal initial snapshot: %v", err)
	}
	if len(snap.Logs) != 100 {
		t.Fatalf("expected 100 wrapped logs, got %d", len(snap.Logs))
	}
	if snap.Logs[0].Payload != "msg-030" || snap.Logs[99].Payload != "msg-129" {
		t.Fatalf("unexpected wrapped range: first=%q last=%q", snap.Logs[0].Payload, snap.Logs[99].Payload)
	}

	// Grow to 500 and verify chronological order is preserved and new entries append cleanly.
	if got := ring.SetCapacity(500); got != 500 {
		t.Fatalf("expected grown capacity 500, got %d", got)
	}
	for i := 130; i < 260; i++ {
		ring.Push("info", fmt.Sprintf("msg-%03d", i))
	}
	if err := json.Unmarshal(ring.MarshalSnapshotSinceJSON(0), &snap); err != nil {
		t.Fatalf("unmarshal grown snapshot: %v", err)
	}
	if len(snap.Logs) != 230 {
		t.Fatalf("expected 230 logs after growth, got %d", len(snap.Logs))
	}
	if snap.Logs[0].Payload != "msg-030" || snap.Logs[229].Payload != "msg-259" {
		t.Fatalf("unexpected grown range: first=%q last=%q", snap.Logs[0].Payload, snap.Logs[229].Payload)
	}

	// Shrink back to 120 and verify newest 120 entries remain and seq advances.
	seqBefore := ring.Seq()
	if got := ring.SetCapacity(120); got != 120 {
		t.Fatalf("expected shrunk capacity 120, got %d", got)
	}
	if ring.Seq() <= seqBefore {
		t.Fatalf("expected seq to advance when shrinking trims entries")
	}
	if err := json.Unmarshal(ring.MarshalSnapshotSinceJSON(0), &snap); err != nil {
		t.Fatalf("unmarshal shrunk snapshot: %v", err)
	}
	if len(snap.Logs) != 120 {
		t.Fatalf("expected 120 logs after shrink, got %d", len(snap.Logs))
	}
	if snap.Logs[0].Payload != "msg-140" || snap.Logs[119].Payload != "msg-259" {
		t.Fatalf("unexpected shrunk range: first=%q last=%q", snap.Logs[0].Payload, snap.Logs[119].Payload)
	}

	// Upper bound clamp at maxBufferedKernelLogsCap.
	if got := ring.SetCapacity(99999); got != maxBufferedKernelLogsCap {
		t.Fatalf("expected clamped max capacity %d, got %d", maxBufferedKernelLogsCap, got)
	}
}
