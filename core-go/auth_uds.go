package main

import (
	"bufio"
	"bytes"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	udsAuthReadTimeout         = 10 * time.Second
	udsInnerDialTimeout        = 2 * time.Second
	udsInnerDialRetryBudget    = 500 * time.Millisecond
	udsHalfCloseGraceTimeout   = 200 * time.Millisecond
	udsReaderBufSize           = 4096
	udsCopyBufSize             = 8192
	udsMaxHeaderLines          = 256
	udsMaxHeaderBytes          = 64 * 1024
	udsMaxPatchBodyBytes       = 64 * 1024
	udsUnauthorizedResponse    = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 26\r\nConnection: close\r\n\r\n{\"message\":\"Unauthorized\"}"
	udsBadRequestResponse      = "HTTP/1.1 400 Bad Request\r\nContent-Length: 25\r\nConnection: close\r\n\r\n{\"message\":\"Bad Request\"}"
	udsPayloadTooLargeResponse = "HTTP/1.1 413 Payload Too Large\r\nContent-Length: 31\r\nConnection: close\r\n\r\n{\"message\":\"Payload too large\"}"
	udsHeadersTooLargeResponse = "HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 31\r\nConnection: close\r\n\r\n{\"message\":\"Headers too large\"}"
	udsBadGatewayResponse      = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 25\r\nConnection: close\r\n\r\n{\"message\":\"Bad Gateway\"}"
)

type coreStatsSnapshot struct {
	Up     int64
	Down   int64
	Conns  int
	Inuse  uint64
	LogSeq uint64
}

var (
	errHeaderTooLarge = errors.New("request headers exceed maximum allowed size")

	udsReaderPool = sync.Pool{
		New: func() any {
			return bufio.NewReaderSize(nil, udsReaderBufSize)
		},
	}
	udsCopyBufPool = sync.Pool{
		New: func() any {
			b := make([]byte, udsCopyBufSize)
			return &b
		},
	}

	// Hooks wired by main.go on Android builds (overridable in unit tests).
	coreStatsProvider    func() coreStatsSnapshot
	proxyAddrsProvider   func() map[string]string
	patchConfigsProvider func(body []byte) (int, []byte)
)

// authUdsGateway exposes an authenticated, 0600-permissioned Unix Domain Socket
// in front of Mihomo's internal UDS listener (which ignores secrets and chmods
// its own socket to 0666 asynchronously).
type authUdsGateway struct {
	listenPath string
	innerPath  string
	secret     string
	listener   net.Listener

	mu          sync.Mutex
	closed      bool
	activeConns map[net.Conn]struct{}
	wg          sync.WaitGroup
}

func startAuthUdsGateway(listenPath, innerPath, secret string) (*authUdsGateway, error) {
	if listenPath == "" {
		return nil, errors.New("gateway unix socket path is empty")
	}
	if innerPath == "" {
		return nil, errors.New("inner unix socket path is empty")
	}

	sockDir := filepath.Dir(listenPath)
	if err := os.MkdirAll(sockDir, 0o700); err != nil {
		return nil, fmt.Errorf("mkdir gateway unix socket dir failed: %w", err)
	}
	_ = os.Chmod(sockDir, 0o700)
	_ = os.Remove(listenPath)

	ln, err := net.Listen("unix", listenPath)
	if err != nil {
		return nil, fmt.Errorf("listen gateway unix socket failed: %w", err)
	}

	// Tighten socket permissions BEFORE accepting any client connections so
	// there is never a window where the external socket is world-accessible.
	if err := os.Chmod(listenPath, 0o600); err != nil {
		_ = ln.Close()
		_ = os.Remove(listenPath)
		return nil, fmt.Errorf("chmod gateway unix socket failed: %w", err)
	}

	gw := &authUdsGateway{
		listenPath:  listenPath,
		innerPath:   innerPath,
		secret:      secret,
		listener:    ln,
		activeConns: make(map[net.Conn]struct{}),
	}

	gw.wg.Add(1)
	go gw.acceptLoop()
	return gw, nil
}

// waitForInnerSocket waits up to timeout for Mihomo's asynchronous startUnix
// goroutine to bind innerSockPath, then tightens its permissions to 0600.
func waitForInnerSocket(innerSockPath string, timeout time.Duration) {
	if innerSockPath == "" {
		return
	}
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		if _, err := os.Stat(innerSockPath); err == nil {
			// Give Mihomo's startUnix goroutine a brief moment to execute its
			// post-Listen chmod(0666), then override it to 0600.
			time.Sleep(15 * time.Millisecond)
			_ = os.Chmod(innerSockPath, 0o600)
			if time.Now().Before(deadline) {
				time.Sleep(20 * time.Millisecond)
				if info, statErr := os.Stat(innerSockPath); statErr == nil && info.Mode().Perm() != 0o600 {
					_ = os.Chmod(innerSockPath, 0o600)
				}
			}
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func (g *authUdsGateway) Close() error {
	g.mu.Lock()
	if g.closed {
		g.mu.Unlock()
		return nil
	}
	g.closed = true
	conns := make([]net.Conn, 0, len(g.activeConns))
	for c := range g.activeConns {
		conns = append(conns, c)
	}
	clear(g.activeConns)
	g.mu.Unlock()

	err := g.listener.Close()
	for _, c := range conns {
		_ = c.Close()
	}
	g.wg.Wait()
	_ = os.Remove(g.listenPath)
	return err
}

func (g *authUdsGateway) isClosed() bool {
	g.mu.Lock()
	closed := g.closed
	g.mu.Unlock()
	return closed
}

func (g *authUdsGateway) trackConn(conn net.Conn) bool {
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.closed {
		return false
	}
	g.activeConns[conn] = struct{}{}
	return true
}

func (g *authUdsGateway) activeConnCount() int {
	g.mu.Lock()
	n := len(g.activeConns)
	g.mu.Unlock()
	return n
}

func (g *authUdsGateway) untrackAndClose(conn net.Conn) {
	g.mu.Lock()
	delete(g.activeConns, conn)
	g.mu.Unlock()
	_ = conn.Close()
}

func (g *authUdsGateway) acceptLoop() {
	defer g.wg.Done()
	for {
		conn, err := g.listener.Accept()
		if err != nil {
			if g.isClosed() || errors.Is(err, net.ErrClosed) {
				return
			}
			time.Sleep(5 * time.Millisecond)
			continue
		}
		if !g.trackConn(conn) {
			_ = conn.Close()
			return
		}
		g.wg.Add(1)
		go g.handleConn(conn)
	}
}

func (g *authUdsGateway) dialInner() (net.Conn, error) {
	deadline := time.Now().Add(udsInnerDialRetryBudget)
	var lastErr error
	for {
		conn, err := net.DialTimeout("unix", g.innerPath, udsInnerDialTimeout)
		if err == nil {
			return conn, nil
		}
		lastErr = err
		if g.isClosed() || time.Now().After(deadline) {
			return nil, lastErr
		}
		time.Sleep(25 * time.Millisecond)
	}
}

func trimCRLF(s string) string {
	s = strings.TrimSuffix(s, "\n")
	s = strings.TrimSuffix(s, "\r")
	return s
}

// readLineLimited reads a single CRLF/LF-delimited line from br without ever
// allocating beyond maxBytes, preserving any already-buffered payload bytes in br.
func readLineLimited(br *bufio.Reader, maxBytes int) (string, int, error) {
	if maxBytes <= 0 {
		return "", 0, errHeaderTooLarge
	}
	var buf []byte
	total := 0
	for {
		slice, err := br.ReadSlice('\n')
		total += len(slice)
		if total > maxBytes {
			return "", total, errHeaderTooLarge
		}
		if err == nil {
			if buf == nil {
				return trimCRLF(string(slice)), total, nil
			}
			buf = append(buf, slice...)
			return trimCRLF(string(buf)), total, nil
		}
		if errors.Is(err, bufio.ErrBufferFull) {
			buf = append(buf, slice...)
			continue
		}
		return "", total, err
	}
}

func hasConnectionToken(headerValue, token string) bool {
	for _, part := range strings.Split(headerValue, ",") {
		if strings.EqualFold(strings.TrimSpace(part), token) {
			return true
		}
	}
	return false
}

func closeWriteConn(conn net.Conn) {
	if cw, ok := conn.(interface{ CloseWrite() error }); ok {
		_ = cw.CloseWrite()
	}
}

func (g *authUdsGateway) handleConn(clientConn net.Conn) {
	defer g.wg.Done()
	defer g.untrackAndClose(clientConn)

	_ = clientConn.SetReadDeadline(time.Now().Add(udsAuthReadTimeout))

	br := udsReaderPool.Get().(*bufio.Reader)
	br.Reset(clientConn)
	defer func() {
		br.Reset(nil)
		udsReaderPool.Put(br)
	}()
	remaining := udsMaxHeaderBytes

	reqLine, n, err := readLineLimited(br, remaining)
	if err != nil {
		if errors.Is(err, errHeaderTooLarge) {
			_, _ = io.WriteString(clientConn, udsHeadersTooLargeResponse)
		}
		return
	}
	remaining -= n

	if strings.ContainsAny(reqLine, "\r\n") {
		_, _ = io.WriteString(clientConn, udsBadRequestResponse)
		return
	}

	parts := strings.SplitN(reqLine, " ", 3)
	if len(parts) != 3 || parts[0] == "" || parts[1] == "" || (parts[2] != "HTTP/1.1" && parts[2] != "HTTP/1.0") {
		_, _ = io.WriteString(clientConn, udsBadRequestResponse)
		return
	}

	rawHeaders := make([]string, 0, 16)
	var authHeaders []string
	hasUpgradeHeader := false
	hasConnectionUpgrade := false
	hasContentLength := false
	contentLength := int64(-1)
	hasTransferEncoding := false
	headerBytes := n

	for {
		line, lineLen, err := readLineLimited(br, remaining)
		if err != nil {
			if errors.Is(err, errHeaderTooLarge) {
				_, _ = io.WriteString(clientConn, udsHeadersTooLargeResponse)
			}
			return
		}
		remaining -= lineLen
		headerBytes += lineLen
		if line == "" {
			break
		}
		if strings.ContainsAny(line, "\r\n") {
			_, _ = io.WriteString(clientConn, udsBadRequestResponse)
			return
		}
		if len(rawHeaders) >= udsMaxHeaderLines {
			_, _ = io.WriteString(clientConn, udsHeadersTooLargeResponse)
			return
		}
		rawHeaders = append(rawHeaders, line)
		if colon := strings.IndexByte(line, ':'); colon > 0 {
			name := strings.TrimSpace(line[:colon])
			val := strings.TrimSpace(line[colon+1:])
			switch {
			case strings.EqualFold(name, "Authorization"):
				authHeaders = append(authHeaders, val)
			case strings.EqualFold(name, "Upgrade"):
				if val != "" {
					hasUpgradeHeader = true
				}
			case strings.EqualFold(name, "Connection"):
				if hasConnectionToken(val, "upgrade") {
					hasConnectionUpgrade = true
				}
			case strings.EqualFold(name, "Content-Length"):
				cl, parseErr := strconv.ParseInt(val, 10, 64)
				if parseErr != nil || cl < 0 {
					_, _ = io.WriteString(clientConn, udsBadRequestResponse)
					return
				}
				if hasContentLength && cl != contentLength {
					_, _ = io.WriteString(clientConn, udsBadRequestResponse)
					return
				}
				hasContentLength = true
				contentLength = cl
			case strings.EqualFold(name, "Transfer-Encoding"):
				if val != "" {
					hasTransferEncoding = true
				}
			}
		}
	}

	if !isUdsRequestAuthorized(g.secret, parts[1], authHeaders) {
		_, _ = io.WriteString(clientConn, udsUnauthorizedResponse)
		return
	}

	// Authenticated internal endpoints handled directly in the UDS gateway
	// to avoid inner HTTP round-trips and expose mobile-specific telemetry.
	reqPath := parts[1]
	if qIdx := strings.IndexByte(reqPath, '?'); qIdx >= 0 {
		reqPath = reqPath[:qIdx]
	}
	if parts[0] == "GET" {
		switch reqPath {
		case "/cm-logs":
			since := parseQueryUint64(parts[1], "since")
			writeUdsJSONResponse(clientConn, globalLogRing.MarshalSnapshotSinceJSON(since))
			return
		case "/cm-stats":
			writeUdsJSONResponse(clientConn, marshalCoreStatsJSON())
			return
		case "/cm-proxy-addrs":
			writeUdsJSONResponse(clientConn, marshalProxyAddrsJSON())
			return
		}
	}
	// Mihomo compiled with the `cmfa` tag enables embedMode, which removes PATCH /configs
	// from its inner router and responds 405 Method Not Allowed. Handle safe runtime patches
	// directly in the authenticated gateway.
	if parts[0] == "PATCH" && reqPath == "/configs" {
		if provider := patchConfigsProvider; provider != nil {
			if hasTransferEncoding {
				_, _ = io.WriteString(clientConn, udsBadRequestResponse)
				return
			}
			if contentLength > udsMaxPatchBodyBytes {
				_, _ = io.WriteString(clientConn, udsPayloadTooLargeResponse)
				return
			}
			var body []byte
			if contentLength > 0 {
				body = make([]byte, contentLength)
				if _, err := io.ReadFull(br, body); err != nil {
					_, _ = io.WriteString(clientConn, udsBadRequestResponse)
					return
				}
			}
			statusCode, respBody := provider(body)
			writeUdsStatusResponse(clientConn, statusCode, respBody)
			return
		}
	}

	// Clear the header read deadline so streaming endpoints (/logs, /traffic,
	// /connections, WebSockets) stay open indefinitely.
	_ = clientConn.SetReadDeadline(time.Time{})

	innerConn, err := g.dialInner()
	if err != nil {
		_, _ = io.WriteString(clientConn, udsBadGatewayResponse)
		return
	}
	if !g.trackConn(innerConn) {
		_ = innerConn.Close()
		return
	}
	defer g.untrackAndClose(innerConn)

	isUpgrade := hasUpgradeHeader && hasConnectionUpgrade

	var head strings.Builder
	head.Grow(headerBytes + 32)
	head.WriteString(reqLine)
	head.WriteString("\r\n")
	for _, h := range rawHeaders {
		if !isUpgrade {
			if colon := strings.IndexByte(h, ':'); colon > 0 {
				name := strings.TrimSpace(h[:colon])
				if strings.EqualFold(name, "Connection") || strings.EqualFold(name, "Keep-Alive") {
					continue
				}
			}
		}
		head.WriteString(h)
		head.WriteString("\r\n")
	}
	if !isUpgrade {
		head.WriteString("Connection: close\r\n")
	}
	head.WriteString("\r\n")

	if _, err := io.WriteString(innerConn, head.String()); err != nil {
		return
	}

	clientToInnerDone := make(chan struct{})
	innerToClientDone := make(chan struct{})

	go func() {
		defer close(clientToInnerDone)
		bufPtr := udsCopyBufPool.Get().(*[]byte)
		defer udsCopyBufPool.Put(bufPtr)
		_, _ = io.CopyBuffer(innerConn, br, *bufPtr)
		closeWriteConn(innerConn)
	}()

	go func() {
		defer close(innerToClientDone)
		bufPtr := udsCopyBufPool.Get().(*[]byte)
		defer udsCopyBufPool.Put(bufPtr)
		_, _ = io.CopyBuffer(clientConn, innerConn, *bufPtr)
		closeWriteConn(clientConn)
	}()

	select {
	case <-innerToClientDone:
		closeWriteConn(clientConn)
		select {
		case <-clientToInnerDone:
		case <-time.After(udsHalfCloseGraceTimeout):
			_ = clientConn.SetDeadline(time.Now())
			_ = clientConn.Close()
			<-clientToInnerDone
		}
	case <-clientToInnerDone:
		closeWriteConn(innerConn)
		if isUpgrade {
			select {
			case <-innerToClientDone:
			case <-time.After(udsHalfCloseGraceTimeout):
				_ = innerConn.SetDeadline(time.Now())
				_ = innerConn.Close()
				<-innerToClientDone
			}
		} else {
			<-innerToClientDone
		}
	}
}

func isUdsRequestAuthorized(secret string, requestTarget string, authHeaders []string) bool {
	if secret == "" {
		return true
	}
	secretBytes := []byte(secret)
	for _, headerVal := range authHeaders {
		if len(headerVal) >= 7 && strings.EqualFold(headerVal[:7], "Bearer ") {
			token := strings.TrimSpace(headerVal[7:])
			if subtle.ConstantTimeCompare([]byte(token), secretBytes) == 1 {
				return true
			}
		}
	}
	if u, err := url.ParseRequestURI(requestTarget); err == nil {
		if token := u.Query().Get("token"); token != "" {
			if subtle.ConstantTimeCompare([]byte(token), secretBytes) == 1 {
				return true
			}
		}
	}
	return false
}

func writeUdsJSONResponse(conn net.Conn, body []byte) {
	writeUdsStatusResponse(conn, 200, body)
}

func writeUdsStatusResponse(conn net.Conn, statusCode int, body []byte) {
	if statusCode == 204 {
		_, _ = io.WriteString(conn, "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
		return
	}
	reason := "OK"
	switch statusCode {
	case 400:
		reason = "Bad Request"
	case 401:
		reason = "Unauthorized"
	case 404:
		reason = "Not Found"
	case 413:
		reason = "Payload Too Large"
	case 500:
		reason = "Internal Server Error"
	}
	resp := fmt.Sprintf(
		"HTTP/1.1 %d %s\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n",
		statusCode,
		reason,
		len(body),
	)
	_, _ = io.WriteString(conn, resp)
	if len(body) > 0 {
		_, _ = conn.Write(body)
	}
}

func parseQueryUint64(requestTarget, key string) uint64 {
	qIdx := strings.IndexByte(requestTarget, '?')
	if qIdx < 0 || qIdx+1 >= len(requestTarget) {
		return 0
	}
	vals, err := url.ParseQuery(requestTarget[qIdx+1:])
	if err != nil {
		return 0
	}
	raw := strings.TrimSpace(vals.Get(key))
	if raw == "" {
		return 0
	}
	v, err := strconv.ParseUint(raw, 10, 64)
	if err != nil {
		return 0
	}
	return v
}

func marshalCoreStatsJSON() []byte {
	var stats coreStatsSnapshot
	if provider := coreStatsProvider; provider != nil {
		stats = provider()
	} else {
		var ms runtime.MemStats
		runtime.ReadMemStats(&ms)
		stats = coreStatsSnapshot{
			Inuse:  ms.HeapInuse + ms.StackInuse,
			LogSeq: globalLogRing.Seq(),
		}
	}
	b := make([]byte, 0, 96)
	b = append(b, `{"up":`...)
	b = strconv.AppendInt(b, stats.Up, 10)
	b = append(b, `,"down":`...)
	b = strconv.AppendInt(b, stats.Down, 10)
	b = append(b, `,"conns":`...)
	b = strconv.AppendInt(b, int64(stats.Conns), 10)
	b = append(b, `,"inuse":`...)
	b = strconv.AppendUint(b, stats.Inuse, 10)
	b = append(b, `,"logSeq":`...)
	b = strconv.AppendUint(b, stats.LogSeq, 10)
	b = append(b, '}')
	return b
}

func marshalProxyAddrsJSON() []byte {
	var addrs map[string]string
	if provider := proxyAddrsProvider; provider != nil {
		addrs = provider()
	}
	if len(addrs) == 0 {
		return []byte(`{}`)
	}
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(addrs); err != nil {
		return []byte(`{}`)
	}
	return bytes.TrimSpace(buf.Bytes())
}
