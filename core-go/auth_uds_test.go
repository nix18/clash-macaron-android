package main

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestAuthUdsGateway(t *testing.T) {
	// Keep temp directory short so sun_path stays well within Unix 104-byte limits.
	tmpDir, err := os.MkdirTemp("", "auds-")
	if err != nil {
		t.Fatalf("MkdirTemp failed: %v", err)
	}
	t.Cleanup(func() {
		_ = os.RemoveAll(tmpDir)
	})

	innerSock := filepath.Join(tmpDir, "in.sock")
	gwSock := filepath.Join(tmpDir, "gw.sock")
	const testSecret = "super-secret-token-64"

	// Mock inner Mihomo HTTP + Upgrade server on innerSock.
	innerLn, err := net.Listen("unix", innerSock)
	if err != nil {
		t.Fatalf("listen inner unix socket failed: %v", err)
	}
	var secretActionHits atomic.Int32
	idleWsRelease := make(chan struct{})
	t.Cleanup(func() {
		close(idleWsRelease)
	})

	mux := http.NewServeMux()
	mux.HandleFunc("/version", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte(`{"version":"v1.19.35"}`))
	})
	mux.HandleFunc("/secret-action", func(w http.ResponseWriter, r *http.Request) {
		secretActionHits.Add(1)
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte(`{"ok":true}`))
	})
	mux.HandleFunc("/echo", func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write(body)
	})
	mux.HandleFunc("/ws", func(w http.ResponseWriter, r *http.Request) {
		if !strings.EqualFold(r.Header.Get("Upgrade"), "websocket") {
			http.Error(w, "missing upgrade header", http.StatusBadRequest)
			return
		}
		hj, ok := w.(http.Hijacker)
		if !ok {
			http.Error(w, "hijack unsupported", http.StatusInternalServerError)
			return
		}
		conn, rw, err := hj.Hijack()
		if err != nil {
			return
		}
		defer conn.Close()
		_, _ = rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
		_ = rw.Flush()
		line, err := rw.ReadString('\n')
		if err == nil {
			_, _ = rw.WriteString("echo:" + line)
			_ = rw.Flush()
		}
	})
	mux.HandleFunc("/ws-idle", func(w http.ResponseWriter, r *http.Request) {
		if !strings.EqualFold(r.Header.Get("Upgrade"), "websocket") {
			http.Error(w, "missing upgrade header", http.StatusBadRequest)
			return
		}
		hj, ok := w.(http.Hijacker)
		if !ok {
			http.Error(w, "hijack unsupported", http.StatusInternalServerError)
			return
		}
		conn, rw, err := hj.Hijack()
		if err != nil {
			return
		}
		defer conn.Close()
		_, _ = rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
		_ = rw.Flush()
		// Mimic Mihomo getLogs(): stay idle without reading from conn until test cleanup.
		<-idleWsRelease
	})
	innerSrv := &http.Server{Handler: mux}
	go func() {
		_ = innerSrv.Serve(innerLn)
	}()
	t.Cleanup(func() {
		_ = innerSrv.Close()
		_ = innerLn.Close()
	})

	gw, err := startAuthUdsGateway(gwSock, innerSock, testSecret)
	if err != nil {
		t.Fatalf("startAuthUdsGateway failed: %v", err)
	}
	t.Cleanup(func() {
		_ = gw.Close()
	})

	// Assert gateway socket file mode == 0600 on Unix platforms.
	if runtime.GOOS != "windows" {
		info, err := os.Stat(gwSock)
		if err != nil {
			t.Fatalf("stat gateway socket failed: %v", err)
		}
		if got := info.Mode().Perm(); got != 0o600 {
			t.Fatalf("expected gateway socket mode 0600, got %#o", got)
		}
	}

	newClient := func() *http.Client {
		return &http.Client{
			Timeout: 3 * time.Second,
			Transport: &http.Transport{
				DisableKeepAlives: true,
				DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
					var d net.Dialer
					return d.DialContext(ctx, "unix", gwSock)
				},
			},
		}
	}

	// 1. Unauthenticated request -> 401
	t.Run("unauthenticated_returns_401", func(t *testing.T) {
		resp, err := newClient().Get("http://localhost/version")
		if err != nil {
			t.Fatalf("request failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401, got %d (body=%q)", resp.StatusCode, string(body))
		}
		if string(body) != `{"message":"Unauthorized"}` {
			t.Fatalf("unexpected 401 body: %q", string(body))
		}
	})

	// 2. Wrong Bearer token -> 401
	t.Run("wrong_bearer_returns_401", func(t *testing.T) {
		req, err := http.NewRequest(http.MethodGet, "http://localhost/version", nil)
		if err != nil {
			t.Fatalf("NewRequest failed: %v", err)
		}
		req.Header.Set("Authorization", "Bearer wrong-token")
		resp, err := newClient().Do(req)
		if err != nil {
			t.Fatalf("request failed: %v", err)
		}
		defer resp.Body.Close()
		if resp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401, got %d", resp.StatusCode)
		}
	})

	// 3. Wrong ?token= query parameter -> 401
	t.Run("wrong_query_token_returns_401", func(t *testing.T) {
		resp, err := newClient().Get("http://localhost/version?token=wrong-token")
		if err != nil {
			t.Fatalf("request failed: %v", err)
		}
		defer resp.Body.Close()
		if resp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401, got %d", resp.StatusCode)
		}
	})

	// 4. Valid Bearer token -> 200
	t.Run("valid_bearer_returns_200", func(t *testing.T) {
		req, err := http.NewRequest(http.MethodGet, "http://localhost/version", nil)
		if err != nil {
			t.Fatalf("NewRequest failed: %v", err)
		}
		req.Header.Set("Authorization", "Bearer "+testSecret)
		resp, err := newClient().Do(req)
		if err != nil {
			t.Fatalf("request failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200, got %d (body=%q)", resp.StatusCode, string(body))
		}
		if string(body) != `{"version":"v1.19.35"}` {
			t.Fatalf("unexpected body: %q", string(body))
		}
	})

	// 5. Valid ?token= query parameter -> 200
	t.Run("valid_query_token_returns_200", func(t *testing.T) {
		resp, err := newClient().Get("http://localhost/version?token=" + testSecret)
		if err != nil {
			t.Fatalf("request failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200, got %d (body=%q)", resp.StatusCode, string(body))
		}
		if string(body) != `{"version":"v1.19.35"}` {
			t.Fatalf("unexpected body: %q", string(body))
		}
	})

	// 6. Valid Bearer POST body forwarding -> 200 with full body intact
	t.Run("valid_bearer_post_body_forwarded", func(t *testing.T) {
		payload := `{"path":"/data/config.yaml","note":"🇭🇰 香港节点"}`
		req, err := http.NewRequest(http.MethodPut, "http://localhost/echo", strings.NewReader(payload))
		if err != nil {
			t.Fatalf("NewRequest failed: %v", err)
		}
		req.Header.Set("Authorization", "Bearer "+testSecret)
		resp, err := newClient().Do(req)
		if err != nil {
			t.Fatalf("request failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200, got %d", resp.StatusCode)
		}
		if string(body) != payload {
			t.Fatalf("expected echoed body %q, got %q", payload, string(body))
		}
	})

	// 7. Bidirectional WebSocket-style upgrade stream with ?token= -> 101 + frame echo
	t.Run("valid_query_token_upgrade_bidirectional", func(t *testing.T) {
		conn, err := net.DialTimeout("unix", gwSock, 2*time.Second)
		if err != nil {
			t.Fatalf("dial gateway failed: %v", err)
		}
		defer conn.Close()
		_ = conn.SetDeadline(time.Now().Add(3 * time.Second))

		req := "GET /ws?token=" + testSecret + " HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
		if _, err := io.WriteString(conn, req); err != nil {
			t.Fatalf("write upgrade request failed: %v", err)
		}

		br := bufio.NewReader(conn)
		statusLine, err := br.ReadString('\n')
		if err != nil {
			t.Fatalf("read status line failed: %v", err)
		}
		if !strings.HasPrefix(statusLine, "HTTP/1.1 101 ") {
			t.Fatalf("expected 101 Switching Protocols, got %q", statusLine)
		}
		for {
			line, err := br.ReadString('\n')
			if err != nil {
				t.Fatalf("read upgrade headers failed: %v", err)
			}
			if line == "\r\n" {
				break
			}
		}

		if _, err := io.WriteString(conn, "ping-frame\n"); err != nil {
			t.Fatalf("write stream frame failed: %v", err)
		}
		reply, err := br.ReadString('\n')
		if err != nil {
			t.Fatalf("read stream reply failed: %v", err)
		}
		if reply != "echo:ping-frame\n" {
			t.Fatalf("expected %q, got %q", "echo:ping-frame\n", reply)
		}
	})

	// 8. Default HTTP/1.1 keep-alive (DisableKeepAlives: false) completes without hanging
	// and never allows a subsequent unauthenticated request to reuse an authorized stream.
	t.Run("default_http11_keepalive_completes_without_hang", func(t *testing.T) {
		keepAliveClient := &http.Client{
			Timeout: 2 * time.Second,
			Transport: &http.Transport{
				DisableKeepAlives: false,
				DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
					var d net.Dialer
					return d.DialContext(ctx, "unix", gwSock)
				},
			},
		}

		for i := 0; i < 2; i++ {
			req, err := http.NewRequest(http.MethodGet, "http://localhost/version", nil)
			if err != nil {
				t.Fatalf("NewRequest failed: %v", err)
			}
			req.Header.Set("Authorization", "Bearer "+testSecret)
			resp, err := keepAliveClient.Do(req)
			if err != nil {
				t.Fatalf("keep-alive request %d failed: %v", i, err)
			}
			body, _ := io.ReadAll(resp.Body)
			_ = resp.Body.Close()
			if resp.StatusCode != http.StatusOK {
				t.Fatalf("request %d: expected 200, got %d (body=%q)", i, resp.StatusCode, string(body))
			}
			if string(body) != `{"version":"v1.19.35"}` {
				t.Fatalf("request %d: unexpected body %q", i, string(body))
			}
		}

		// An unauthenticated follow-up on the same client must still get 401.
		resp, err := keepAliveClient.Get("http://localhost/version")
		if err != nil {
			t.Fatalf("unauthenticated follow-up failed: %v", err)
		}
		_ = resp.Body.Close()
		if resp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 on unauthenticated follow-up, got %d", resp.StatusCode)
		}
	})

	// 9. Pipelined unauthenticated second request on the same UDS stream is never executed.
	t.Run("pipelined_unauthenticated_second_request_rejected", func(t *testing.T) {
		secretActionHits.Store(0)

		conn, err := net.DialTimeout("unix", gwSock, 2*time.Second)
		if err != nil {
			t.Fatalf("dial gateway failed: %v", err)
		}
		defer conn.Close()
		_ = conn.SetDeadline(time.Now().Add(2 * time.Second))

		pipelined := "GET /secret-action HTTP/1.1\r\n" +
			"Host: localhost\r\n" +
			"Authorization: Bearer " + testSecret + "\r\n" +
			"Connection: keep-alive\r\n" +
			"Keep-Alive: timeout=60\r\n\r\n" +
			"GET /secret-action HTTP/1.1\r\n" +
			"Host: localhost\r\n\r\n"

		if _, err := io.WriteString(conn, pipelined); err != nil {
			t.Fatalf("write pipelined requests failed: %v", err)
		}

		rawResp, err := io.ReadAll(conn)
		if err != nil {
			t.Fatalf("read pipelined response failed: %v", err)
		}
		respText := string(rawResp)
		if !strings.HasPrefix(respText, "HTTP/1.1 200 ") {
			t.Fatalf("expected first response 200 OK, got %q", respText)
		}
		if count := strings.Count(respText, "HTTP/1.1 "); count != 1 {
			t.Fatalf("expected exactly 1 HTTP response on closed stream, got %d (%q)", count, respText)
		}

		// Give the inner server a moment in case a second request were still being dispatched.
		time.Sleep(50 * time.Millisecond)
		if hits := secretActionHits.Load(); hits != 1 {
			t.Fatalf("expected inner /secret-action hit count 1, got %d (pipelined auth bypass!)", hits)
		}
	})

	// 10. WebSocket-like long-lived stream where client disconnects while inner server is idle
	// must tear down cleanly within < 500ms with zero active connection/goroutine leaks.
	t.Run("websocket_idle_client_disconnect_no_leak", func(t *testing.T) {
		conn, err := net.DialTimeout("unix", gwSock, 2*time.Second)
		if err != nil {
			t.Fatalf("dial gateway failed: %v", err)
		}
		_ = conn.SetDeadline(time.Now().Add(2 * time.Second))

		req := "GET /ws-idle?token=" + testSecret + " HTTP/1.1\r\n" +
			"Host: localhost\r\n" +
			"Upgrade: websocket\r\n" +
			"Connection: keep-alive, Upgrade\r\n" +
			"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n" +
			"Sec-WebSocket-Version: 13\r\n\r\n"
		if _, err := io.WriteString(conn, req); err != nil {
			_ = conn.Close()
			t.Fatalf("write upgrade request failed: %v", err)
		}

		br := bufio.NewReader(conn)
		statusLine, err := br.ReadString('\n')
		if err != nil {
			_ = conn.Close()
			t.Fatalf("read status line failed: %v", err)
		}
		if !strings.HasPrefix(statusLine, "HTTP/1.1 101 ") {
			_ = conn.Close()
			t.Fatalf("expected 101 Switching Protocols, got %q", statusLine)
		}
		for {
			line, err := br.ReadString('\n')
			if err != nil {
				_ = conn.Close()
				t.Fatalf("read upgrade headers failed: %v", err)
			}
			if line == "\r\n" {
				break
			}
		}

		// Client disconnects abruptly while inner /ws-idle is still blocked (like getLogs()).
		start := time.Now()
		_ = conn.Close()

		deadline := start.Add(500 * time.Millisecond)
		for time.Now().Before(deadline) {
			if gw.activeConnCount() == 0 {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
		if remaining := gw.activeConnCount(); remaining != 0 {
			t.Fatalf("expected 0 active connections within 500ms after WS client close, still have %d", remaining)
		}
	})

	// 11. Oversized request line and oversized header line are rejected with 431 without unbounded allocation.
	t.Run("oversized_request_line_returns_431", func(t *testing.T) {
		conn, err := net.DialTimeout("unix", gwSock, 2*time.Second)
		if err != nil {
			t.Fatalf("dial gateway failed: %v", err)
		}
		defer conn.Close()
		_ = conn.SetDeadline(time.Now().Add(2 * time.Second))

		hugeReq := "GET /" + strings.Repeat("a", udsMaxHeaderBytes+1024) + " HTTP/1.1\r\nHost: localhost\r\n\r\n"
		go func() {
			_, _ = io.WriteString(conn, hugeReq)
		}()

		statusLine, err := bufio.NewReader(conn).ReadString('\n')
		if err != nil {
			t.Fatalf("read 431 status line failed: %v", err)
		}
		if !strings.HasPrefix(statusLine, "HTTP/1.1 431 ") {
			t.Fatalf("expected 431 Request Header Fields Too Large, got %q", statusLine)
		}
	})

	t.Run("oversized_header_line_returns_431", func(t *testing.T) {
		conn, err := net.DialTimeout("unix", gwSock, 2*time.Second)
		if err != nil {
			t.Fatalf("dial gateway failed: %v", err)
		}
		defer conn.Close()
		_ = conn.SetDeadline(time.Now().Add(2 * time.Second))

		hugeHeader := "GET /version HTTP/1.1\r\nHost: localhost\r\nX-Padding: " +
			strings.Repeat("b", udsMaxHeaderBytes+1024) + "\r\n\r\n"
		go func() {
			_, _ = io.WriteString(conn, hugeHeader)
		}()

		statusLine, err := bufio.NewReader(conn).ReadString('\n')
		if err != nil {
			t.Fatalf("read 431 status line failed: %v", err)
		}
		if !strings.HasPrefix(statusLine, "HTTP/1.1 431 ") {
			t.Fatalf("expected 431 Request Header Fields Too Large, got %q", statusLine)
		}
	})

	// 12. Malformed HTTP version strings are rejected with 400 Bad Request.
	t.Run("malformed_http_version_returns_400", func(t *testing.T) {
		badRequests := []string{
			"GET /version HTTP/1.1 garbage\r\nHost: localhost\r\n\r\n",
			"GET /version HTTP/2.0\r\nHost: localhost\r\n\r\n",
			"GET /version HTTP/\r\nHost: localhost\r\n\r\n",
		}
		for _, rawReq := range badRequests {
			conn, err := net.DialTimeout("unix", gwSock, 2*time.Second)
			if err != nil {
				t.Fatalf("dial gateway failed: %v", err)
			}
			_ = conn.SetDeadline(time.Now().Add(2 * time.Second))
			if _, err := io.WriteString(conn, rawReq); err != nil {
				_ = conn.Close()
				t.Fatalf("write malformed request failed: %v", err)
			}
			statusLine, err := bufio.NewReader(conn).ReadString('\n')
			_ = conn.Close()
			if err != nil {
				t.Fatalf("read 400 status line failed for %q: %v", rawReq, err)
			}
			if !strings.HasPrefix(statusLine, "HTTP/1.1 400 ") {
				t.Fatalf("expected 400 Bad Request for %q, got %q", rawReq, statusLine)
			}
		}
	})

	// 13. /cm-logs requires Bearer auth and returns ring-buffered kernel logs.
	t.Run("cm_logs_ring_buffer_requires_auth_and_returns_entries", func(t *testing.T) {
		globalLogRing.Reset()
		globalLogRing.Push("info", "Mihomo core booted")
		globalLogRing.Push("warning", "[TCP] example.com -> Proxy")

		unauthResp, err := newClient().Get("http://localhost/cm-logs")
		if err != nil {
			t.Fatalf("unauth /cm-logs request failed: %v", err)
		}
		_ = unauthResp.Body.Close()
		if unauthResp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 for unauth /cm-logs, got %d", unauthResp.StatusCode)
		}

		req, err := http.NewRequest(http.MethodGet, "http://localhost/cm-logs", nil)
		if err != nil {
			t.Fatalf("NewRequest failed: %v", err)
		}
		req.Header.Set("Authorization", "Bearer "+testSecret)
		resp, err := newClient().Do(req)
		if err != nil {
			t.Fatalf("auth /cm-logs request failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200 for /cm-logs, got %d (body=%q)", resp.StatusCode, string(body))
		}
		text := string(body)
		if !strings.Contains(text, "Mihomo core booted") || !strings.Contains(text, "example.com -> Proxy") {
			t.Fatalf("unexpected /cm-logs payload: %s", text)
		}

		var snap struct {
			Seq       uint64             `json:"seq"`
			Unchanged bool               `json:"unchanged"`
			Logs      []bufferedLogEntry `json:"logs"`
		}
		if err := json.Unmarshal(body, &snap); err != nil {
			t.Fatalf("unmarshal /cm-logs failed: %v (body=%q)", err, text)
		}
		if snap.Seq == 0 || snap.Unchanged || len(snap.Logs) != 2 {
			t.Fatalf("unexpected initial /cm-logs snapshot: %+v", snap)
		}

		// 13b. /cm-logs?since=<seq> takes unchanged fast path with empty logs.
		sinceReq, err := http.NewRequest(http.MethodGet, fmt.Sprintf("http://localhost/cm-logs?since=%d", snap.Seq), nil)
		if err != nil {
			t.Fatalf("NewRequest failed: %v", err)
		}
		sinceReq.Header.Set("Authorization", "Bearer "+testSecret)
		sinceResp, err := newClient().Do(sinceReq)
		if err != nil {
			t.Fatalf("auth /cm-logs?since request failed: %v", err)
		}
		defer sinceResp.Body.Close()
		sinceBody, _ := io.ReadAll(sinceResp.Body)
		if sinceResp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200 for /cm-logs?since, got %d (body=%q)", sinceResp.StatusCode, string(sinceBody))
		}
		var unchangedSnap struct {
			Seq       uint64             `json:"seq"`
			Unchanged bool               `json:"unchanged"`
			Logs      []bufferedLogEntry `json:"logs"`
		}
		if err := json.Unmarshal(sinceBody, &unchangedSnap); err != nil {
			t.Fatalf("unmarshal /cm-logs?since failed: %v (body=%q)", err, string(sinceBody))
		}
		if unchangedSnap.Seq != snap.Seq || !unchangedSnap.Unchanged || len(unchangedSnap.Logs) != 0 {
			t.Fatalf("expected unchanged fast path for seq=%d, got %+v", snap.Seq, unchangedSnap)
		}

		// 13c. Pushing a new entry invalidates since=<oldSeq> and returns full logs with unchanged=false.
		globalLogRing.Push("error", "dial timeout")
		staleReq, err := http.NewRequest(http.MethodGet, fmt.Sprintf("http://localhost/cm-logs?since=%d", snap.Seq), nil)
		if err != nil {
			t.Fatalf("NewRequest failed: %v", err)
		}
		staleReq.Header.Set("Authorization", "Bearer "+testSecret)
		staleResp, err := newClient().Do(staleReq)
		if err != nil {
			t.Fatalf("auth stale /cm-logs?since request failed: %v", err)
		}
		defer staleResp.Body.Close()
		staleBody, _ := io.ReadAll(staleResp.Body)
		var updatedSnap struct {
			Seq       uint64             `json:"seq"`
			Unchanged bool               `json:"unchanged"`
			Logs      []bufferedLogEntry `json:"logs"`
		}
		if err := json.Unmarshal(staleBody, &updatedSnap); err != nil {
			t.Fatalf("unmarshal updated /cm-logs failed: %v", err)
		}
		if updatedSnap.Seq != snap.Seq+1 || updatedSnap.Unchanged || len(updatedSnap.Logs) != 3 {
			t.Fatalf("expected updated /cm-logs snapshot, got %+v", updatedSnap)
		}
		if updatedSnap.Logs[2].Payload != "dial timeout" {
			t.Fatalf("unexpected newest log entry: %+v", updatedSnap.Logs[2])
		}
	})

	// 14. /cm-stats requires Bearer auth and returns traffic/conns/memory/logSeq snapshot.
	t.Run("cm_stats_requires_auth_and_returns_snapshot", func(t *testing.T) {
		prevProvider := coreStatsProvider
		t.Cleanup(func() { coreStatsProvider = prevProvider })

		globalLogRing.Reset()
		globalLogRing.Push("info", "stats probe")
		wantSeq := globalLogRing.Seq()
		coreStatsProvider = func() coreStatsSnapshot {
			return coreStatsSnapshot{
				Up:     12345,
				Down:   67890,
				Conns:  7,
				Inuse:  16 << 20,
				LogSeq: globalLogRing.Seq(),
			}
		}

		unauthResp, err := newClient().Get("http://localhost/cm-stats")
		if err != nil {
			t.Fatalf("unauth /cm-stats failed: %v", err)
		}
		_ = unauthResp.Body.Close()
		if unauthResp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 for unauth /cm-stats, got %d", unauthResp.StatusCode)
		}

		badReq, _ := http.NewRequest(http.MethodGet, "http://localhost/cm-stats", nil)
		badReq.Header.Set("Authorization", "Bearer wrong-secret")
		badResp, err := newClient().Do(badReq)
		if err != nil {
			t.Fatalf("wrong bearer /cm-stats failed: %v", err)
		}
		_ = badResp.Body.Close()
		if badResp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 for wrong bearer /cm-stats, got %d", badResp.StatusCode)
		}

		req, _ := http.NewRequest(http.MethodGet, "http://localhost/cm-stats", nil)
		req.Header.Set("Authorization", "Bearer "+testSecret)
		resp, err := newClient().Do(req)
		if err != nil {
			t.Fatalf("auth /cm-stats failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200 for /cm-stats, got %d (body=%q)", resp.StatusCode, string(body))
		}
		var stats struct {
			Up     int64  `json:"up"`
			Down   int64  `json:"down"`
			Conns  int    `json:"conns"`
			Inuse  uint64 `json:"inuse"`
			LogSeq uint64 `json:"logSeq"`
		}
		if err := json.Unmarshal(body, &stats); err != nil {
			t.Fatalf("unmarshal /cm-stats failed: %v (body=%q)", err, string(body))
		}
		if stats.Up != 12345 || stats.Down != 67890 || stats.Conns != 7 || stats.Inuse != 16<<20 || stats.LogSeq != wantSeq {
			t.Fatalf("unexpected /cm-stats payload: %+v (want logSeq=%d)", stats, wantSeq)
		}
	})

	// 15. /cm-proxy-addrs requires Bearer auth and returns proxy name -> address map.
	t.Run("cm_proxy_addrs_requires_auth_and_returns_map", func(t *testing.T) {
		prevProvider := proxyAddrsProvider
		t.Cleanup(func() { proxyAddrsProvider = prevProvider })

		proxyAddrsProvider = func() map[string]string {
			return map[string]string{
				"🇭🇰 HK-01":    "hk1.example.com:443",
				"Provider-JP": "203.0.113.10:8443",
			}
		}

		unauthResp, err := newClient().Get("http://localhost/cm-proxy-addrs")
		if err != nil {
			t.Fatalf("unauth /cm-proxy-addrs failed: %v", err)
		}
		_ = unauthResp.Body.Close()
		if unauthResp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 for unauth /cm-proxy-addrs, got %d", unauthResp.StatusCode)
		}

		badReq, _ := http.NewRequest(http.MethodGet, "http://localhost/cm-proxy-addrs", nil)
		badReq.Header.Set("Authorization", "Bearer wrong-secret")
		badResp, err := newClient().Do(badReq)
		if err != nil {
			t.Fatalf("wrong bearer /cm-proxy-addrs failed: %v", err)
		}
		_ = badResp.Body.Close()
		if badResp.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 for wrong bearer /cm-proxy-addrs, got %d", badResp.StatusCode)
		}

		req, _ := http.NewRequest(http.MethodGet, "http://localhost/cm-proxy-addrs", nil)
		req.Header.Set("Authorization", "Bearer "+testSecret)
		resp, err := newClient().Do(req)
		if err != nil {
			t.Fatalf("auth /cm-proxy-addrs failed: %v", err)
		}
		defer resp.Body.Close()
		body, _ := io.ReadAll(resp.Body)
		if resp.StatusCode != http.StatusOK {
			t.Fatalf("expected 200 for /cm-proxy-addrs, got %d (body=%q)", resp.StatusCode, string(body))
		}
		var addrs map[string]string
		if err := json.Unmarshal(body, &addrs); err != nil {
			t.Fatalf("unmarshal /cm-proxy-addrs failed: %v (body=%q)", err, string(body))
		}
		if len(addrs) != 2 || addrs["🇭🇰 HK-01"] != "hk1.example.com:443" || addrs["Provider-JP"] != "203.0.113.10:8443" {
			t.Fatalf("unexpected /cm-proxy-addrs payload: %+v", addrs)
		}
	})

	t.Run("patch_configs_intercepted_in_gateway", func(t *testing.T) {
		var seenBody string
		prev := patchConfigsProvider
		patchConfigsProvider = func(body []byte) (int, []byte) {
			seenBody = string(body)
			if strings.Contains(seenBody, "bad") {
				return 400, []byte(`{"message":"Invalid mode"}`)
			}
			return 204, nil
		}
		t.Cleanup(func() { patchConfigsProvider = prev })

		// Unauthenticated PATCH /configs must still be rejected with 401.
		reqUnauth, _ := http.NewRequest(http.MethodPatch, "http://localhost/configs", strings.NewReader(`{"mode":"global"}`))
		respUnauth, err := newClient().Do(reqUnauth)
		if err != nil {
			t.Fatalf("unauth PATCH /configs failed: %v", err)
		}
		respUnauth.Body.Close()
		if respUnauth.StatusCode != http.StatusUnauthorized {
			t.Fatalf("expected 401 for unauth PATCH /configs, got %d", respUnauth.StatusCode)
		}

		// Valid authenticated PATCH /configs returns 204 and forwards exact JSON body.
		reqOk, _ := http.NewRequest(http.MethodPatch, "http://localhost/configs", strings.NewReader(`{"mode":"global"}`))
		reqOk.Header.Set("Authorization", "Bearer "+testSecret)
		reqOk.Header.Set("Content-Type", "application/json")
		respOk, err := newClient().Do(reqOk)
		if err != nil {
			t.Fatalf("auth PATCH /configs failed: %v", err)
		}
		respOk.Body.Close()
		if respOk.StatusCode != http.StatusNoContent {
			t.Fatalf("expected 204 for PATCH /configs, got %d", respOk.StatusCode)
		}
		if seenBody != `{"mode":"global"}` {
			t.Fatalf("unexpected PATCH /configs body: %q", seenBody)
		}

		// Invalid mode returns 400.
		reqBad, _ := http.NewRequest(http.MethodPatch, "http://localhost/configs", strings.NewReader(`{"mode":"bad"}`))
		reqBad.Header.Set("Authorization", "Bearer "+testSecret)
		respBad, err := newClient().Do(reqBad)
		if err != nil {
			t.Fatalf("bad PATCH /configs failed: %v", err)
		}
		respBad.Body.Close()
		if respBad.StatusCode != http.StatusBadRequest {
			t.Fatalf("expected 400 for invalid PATCH /configs, got %d", respBad.StatusCode)
		}

		// Oversized PATCH /configs (> 64 KiB) returns well-formed JSON 413.
		oversized := strings.Repeat("a", udsMaxPatchBodyBytes+1)
		reqBig, _ := http.NewRequest(http.MethodPatch, "http://localhost/configs", strings.NewReader(oversized))
		reqBig.Header.Set("Authorization", "Bearer "+testSecret)
		respBig, err := newClient().Do(reqBig)
		if err != nil {
			t.Fatalf("oversized PATCH /configs failed: %v", err)
		}
		bigBody, _ := io.ReadAll(respBig.Body)
		respBig.Body.Close()
		if respBig.StatusCode != http.StatusRequestEntityTooLarge {
			t.Fatalf("expected 413 for oversized PATCH /configs, got %d", respBig.StatusCode)
		}
		if string(bigBody) != `{"message":"Payload too large"}` {
			t.Fatalf("unexpected 413 body: %q", string(bigBody))
		}

		// Empty body returns 204.
		reqEmpty, _ := http.NewRequest(http.MethodPatch, "http://localhost/configs", nil)
		reqEmpty.Header.Set("Authorization", "Bearer "+testSecret)
		respEmpty, err := newClient().Do(reqEmpty)
		if err != nil {
			t.Fatalf("empty PATCH /configs failed: %v", err)
		}
		respEmpty.Body.Close()
		if respEmpty.StatusCode != http.StatusNoContent {
			t.Fatalf("expected 204 for empty PATCH /configs, got %d", respEmpty.StatusCode)
		}
	})
}

func TestLogRingBufferCircularWraparound(t *testing.T) {
	var ring logRingBuffer
	total := defaultBufferedKernelLogs + 35
	for i := 0; i < total; i++ {
		ring.Push("info", fmt.Sprintf("entry-%03d", i))
	}
	if got := ring.Seq(); got != uint64(total) {
		t.Fatalf("expected seq=%d, got %d", total, got)
	}

	raw := ring.MarshalSnapshotSinceJSON(0)
	var snap struct {
		Seq       uint64             `json:"seq"`
		Unchanged bool               `json:"unchanged"`
		Logs      []bufferedLogEntry `json:"logs"`
	}
	if err := json.Unmarshal(raw, &snap); err != nil {
		t.Fatalf("unmarshal failed: %v", err)
	}
	if snap.Unchanged || len(snap.Logs) != defaultBufferedKernelLogs {
		t.Fatalf("expected %d entries with unchanged=false, got len=%d unchanged=%v", defaultBufferedKernelLogs, len(snap.Logs), snap.Unchanged)
	}
	firstWant := fmt.Sprintf("entry-%03d", total-defaultBufferedKernelLogs)
	lastWant := fmt.Sprintf("entry-%03d", total-1)
	if snap.Logs[0].Payload != firstWant || snap.Logs[len(snap.Logs)-1].Payload != lastWant {
		t.Fatalf("circular order mismatch: first=%q (want %q), last=%q (want %q)", snap.Logs[0].Payload, firstWant, snap.Logs[len(snap.Logs)-1].Payload, lastWant)
	}

	unchangedRaw := ring.MarshalSnapshotSinceJSON(snap.Seq)
	var unchanged struct {
		Seq       uint64             `json:"seq"`
		Unchanged bool               `json:"unchanged"`
		Logs      []bufferedLogEntry `json:"logs"`
	}
	if err := json.Unmarshal(unchangedRaw, &unchanged); err != nil {
		t.Fatalf("unmarshal unchanged failed: %v", err)
	}
	if !unchanged.Unchanged || unchanged.Seq != snap.Seq || len(unchanged.Logs) != 0 {
		t.Fatalf("unexpected unchanged response: %+v", unchanged)
	}
}
