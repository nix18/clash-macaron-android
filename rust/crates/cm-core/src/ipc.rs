pub use crate::ipc_parse::{
    parse_buffered_logs_bytes, parse_buffered_logs_since_bytes,
    parse_buffered_logs_since_bytes_with_limit, parse_cm_stats_bytes, parse_connections_bytes,
    parse_log_frame, parse_memory_frame, parse_proxies_bytes, parse_proxy_addrs_bytes,
    parse_rules_bytes, push_log_entry_bounded, push_log_entry_bounded_with_limit,
    push_traffic_point_bounded, CmStats, ConnectionTracker,
};
use anyhow::{Context, Result};
use cm_types::{ConnectionView, LogEntry, OutboundMode, ProxyGroupView, RuleView};
use futures_util::StreamExt;
#[cfg(any(unix, test))]
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
#[cfg(any(unix, test))]
use hyper::{header, Request};
use hyper::{Method, StatusCode};
#[cfg(any(unix, test))]
use hyper_util::rt::TokioIo;
use rand::RngCore;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

pub const MAX_TRAFFIC_POINTS: usize = 60;
pub const MAX_LOG_ENTRIES: usize = 150;
pub const MAX_LIVE_CONNECTIONS: usize = 500;
pub const MAX_CLOSED_CONNECTIONS: usize = 60;
pub const DEFAULT_DELAY_CONCURRENCY: usize = 8;

/// Generates a 256-bit cryptographically secure random IPC Bearer secret (64 lowercase hex chars).
pub fn generate_ipc_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Percent-encodes bytes outside RFC 3986 unreserved characters (`A-Za-z0-9-._~`).
pub fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Percent-encodes a single URL path segment, escaping `.` and `..` to prevent dot-segment normalization.
pub fn encode_path_segment(s: &str) -> String {
    match s {
        "." => "%2E".to_string(),
        ".." => "%2E%2E".to_string(),
        _ => percent_encode_component(s),
    }
}

/// IPC transport endpoint supporting Unix Domain Socket (Android/Linux/macOS) and HTTP loopback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEndpoint {
    #[cfg(unix)]
    UnixSocket(std::path::PathBuf),
    Http(String),
}

impl IpcEndpoint {
    pub fn display_name(&self) -> String {
        match self {
            #[cfg(unix)]
            Self::UnixSocket(p) => p.to_string_lossy().into_owned(),
            Self::Http(url) => url.clone(),
        }
    }
}

#[cfg(any(unix, test))]
async fn hyper_http1_exchange<S>(
    stream: S,
    method: Method,
    path_and_query: &str,
    secret: Option<&str>,
    body_bytes: Option<Bytes>,
) -> Result<(StatusCode, Bytes)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .context("IPC HTTP/1.1 handshake failed")?;

    let conn_handle = tokio::spawn(async move {
        let _ = conn.await;
    });

    let payload = body_bytes.unwrap_or_default();
    let has_body = !payload.is_empty();

    let mut builder = Request::builder()
        .method(method)
        .uri(path_and_query)
        .header(header::HOST, "localhost")
        .header(header::CONNECTION, "close");

    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {sec}"));
    }
    if has_body {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, payload.len());
    }

    let req = builder
        .body(Full::new(payload))
        .context("failed to build IPC HTTP request")?;

    let resp = match sender.send_request(req).await {
        Ok(r) => r,
        Err(err) => {
            conn_handle.abort();
            return Err(err).context("failed to send IPC HTTP request");
        }
    };

    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .context("failed to read IPC HTTP response")?
        .to_bytes();
    conn_handle.abort();
    Ok((status, collected))
}

/// Async Mihomo IPC client supporting Unix Domain Sockets (`#[cfg(unix)]`) and HTTP loopback,
/// ALWAYS attaching `Authorization: Bearer <secret>` whenever `secret` is non-empty.
#[derive(Debug, Clone)]
pub struct MihomoClient {
    endpoint: IpcEndpoint,
    secret: Option<String>,
    http_client: Option<reqwest::Client>,
}

impl MihomoClient {
    pub fn new(endpoint: IpcEndpoint, secret: Option<String>) -> Self {
        let cleaned_secret = secret
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let http_client = match endpoint {
            IpcEndpoint::Http(_) => Some(
                reqwest::Client::builder()
                    .no_proxy()
                    .pool_idle_timeout(Duration::from_secs(15))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new()),
            ),
            #[cfg(unix)]
            IpcEndpoint::UnixSocket(_) => None,
        };
        Self {
            endpoint,
            secret: cleaned_secret,
            http_client,
        }
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    pub fn secret(&self) -> Option<&str> {
        self.secret.as_deref()
    }

    async fn request_status_and_bytes(
        &self,
        method: Method,
        path_and_query: &str,
        json_body: Option<&Value>,
        timeout: Duration,
    ) -> Result<(StatusCode, Bytes)> {
        let body_bytes = match json_body {
            Some(val) => Some(Bytes::from(
                serde_json::to_vec(val).context("failed to serialize JSON body")?,
            )),
            None => None,
        };
        let sec = self.secret.as_deref();

        let fut = async {
            match &self.endpoint {
                #[cfg(unix)]
                IpcEndpoint::UnixSocket(sock_path) => {
                    let stream = tokio::net::UnixStream::connect(sock_path)
                        .await
                        .with_context(|| {
                            format!("failed to connect Unix socket {}", sock_path.display())
                        })?;
                    hyper_http1_exchange(stream, method.clone(), path_and_query, sec, body_bytes)
                        .await
                }
                IpcEndpoint::Http(base_url) => {
                    let client = self
                        .http_client
                        .as_ref()
                        .context("HTTP client not initialized for HTTP IPC endpoint")?;
                    let url = format!("{}{}", base_url.trim_end_matches('/'), path_and_query);
                    let mut req = client.request(method.clone(), &url);
                    if let Some(token) = sec.filter(|s| !s.is_empty()) {
                        req = req.bearer_auth(token);
                    }
                    if let Some(raw_body) = body_bytes {
                        req = req
                            .header(reqwest::header::CONTENT_TYPE, "application/json")
                            .body(raw_body);
                    }
                    let resp = req
                        .send()
                        .await
                        .with_context(|| format!("Mihomo HTTP request failed: {url}"))?;
                    let status = resp.status();
                    let data = resp
                        .bytes()
                        .await
                        .context("failed to read Mihomo HTTP response body")?;
                    Ok((status, data))
                }
            }
        };

        tokio::time::timeout(timeout, fut)
            .await
            .with_context(|| format!("Mihomo API timeout ({method} {path_and_query})"))?
    }

    async fn request_bytes(
        &self,
        method: Method,
        path_and_query: &str,
        json_body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Bytes> {
        let (status, bytes) = self
            .request_status_and_bytes(method.clone(), path_and_query, json_body, timeout)
            .await?;
        if !status.is_success() {
            let detail = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).trim().to_string());
            anyhow::bail!("Mihomo API {method} {path_and_query} error ({status}): {detail}");
        }
        Ok(bytes)
    }

    pub async fn get_version(&self) -> Result<String> {
        let bytes = self
            .request_bytes(Method::GET, "/version", None, Duration::from_secs(3))
            .await?;
        let val: Value = serde_json::from_slice(&bytes).context("invalid /version JSON")?;
        Ok(val
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string())
    }

    pub async fn get_configs(&self) -> Result<Value> {
        let bytes = self
            .request_bytes(Method::GET, "/configs", None, Duration::from_secs(5))
            .await?;
        serde_json::from_slice(&bytes).context("invalid /configs JSON")
    }

    pub async fn patch_configs(&self, patch: &Value) -> Result<()> {
        self.request_bytes(
            Method::PATCH,
            "/configs",
            Some(patch),
            Duration::from_secs(8),
        )
        .await?;
        Ok(())
    }

    pub async fn reload_configs(&self, force: bool, config_path: &Path) -> Result<()> {
        let path = if force {
            "/configs?force=true"
        } else {
            "/configs?force=false"
        };
        let payload = serde_json::json!({ "path": config_path.to_string_lossy() });
        self.request_bytes(Method::PUT, path, Some(&payload), Duration::from_secs(15))
            .await?;
        Ok(())
    }

    pub async fn get_proxies(
        &self,
        mode: OutboundMode,
        ordered_group_names: &[String],
    ) -> Result<Vec<ProxyGroupView>> {
        if mode == OutboundMode::Direct {
            return Ok(Vec::new());
        }
        let bytes = self
            .request_bytes(Method::GET, "/proxies", None, Duration::from_secs(8))
            .await?;
        parse_proxies_bytes(&bytes, mode, ordered_group_names)
    }

    pub async fn select_proxy(&self, group: &str, node: &str) -> Result<()> {
        let encoded = encode_path_segment(group);
        let path = format!("/proxies/{encoded}");
        let body = serde_json::json!({ "name": node });
        self.request_bytes(Method::PUT, &path, Some(&body), Duration::from_secs(5))
            .await?;
        Ok(())
    }

    pub async fn test_node_delay(
        &self,
        node: &str,
        test_url: &str,
        timeout_ms: u32,
    ) -> Result<u32> {
        let effective_url = if test_url.trim().is_empty() {
            "https://www.gstatic.com/generate_204"
        } else {
            test_url.trim()
        };
        let safe_timeout = timeout_ms.clamp(500, 30_000);
        let encoded_node = encode_path_segment(node);
        let encoded_url = percent_encode_component(effective_url);
        let path =
            format!("/proxies/{encoded_node}/delay?url={encoded_url}&timeout={safe_timeout}");
        let req_timeout = Duration::from_millis(u64::from(safe_timeout) + 2_500);

        let bytes = self
            .request_bytes(Method::GET, &path, None, req_timeout)
            .await?;
        let val: Value = serde_json::from_slice(&bytes).context("invalid delay JSON")?;
        let delay = val.get("delay").and_then(Value::as_u64).unwrap_or(0) as u32;
        if delay == 0 {
            anyhow::bail!("node '{node}' timed out");
        }
        Ok(delay)
    }

    /// Streams node delay measurements via `JoinSet` + bounded `Semaphore` (default 8).
    pub async fn test_group_delays_stream(
        &self,
        nodes: Vec<String>,
        test_url: String,
        timeout_ms: u32,
        concurrency: usize,
        tx: mpsc::UnboundedSender<(String, Option<u32>)>,
    ) {
        let limit = concurrency.clamp(1, 32);
        let sem = Arc::new(Semaphore::new(limit));
        let mut set = tokio::task::JoinSet::new();
        let mut seen = HashSet::new();

        for node in nodes {
            if !seen.insert(node.clone()) {
                continue;
            }
            let client = self.clone();
            let sem_clone = Arc::clone(&sem);
            let url_clone = test_url.clone();
            set.spawn(async move {
                let _permit = sem_clone.acquire_owned().await.ok();
                let res = client
                    .test_node_delay(&node, &url_clone, timeout_ms)
                    .await
                    .ok();
                (node, res)
            });
        }

        while let Some(joined) = set.join_next().await {
            if let Ok(pair) = joined {
                if tx.send(pair).is_err() {
                    set.abort_all();
                    break;
                }
            }
        }
    }

    pub async fn get_rules(&self) -> Result<Vec<RuleView>> {
        let bytes = self
            .request_bytes(Method::GET, "/rules", None, Duration::from_secs(8))
            .await?;
        parse_rules_bytes(&bytes)
    }

    pub async fn set_rule_disabled(&self, index: usize, disabled: bool) -> Result<()> {
        let mut map = serde_json::Map::new();
        map.insert(index.to_string(), Value::Bool(disabled));
        self.request_bytes(
            Method::PATCH,
            "/rules/disable",
            Some(&Value::Object(map)),
            Duration::from_secs(5),
        )
        .await?;
        Ok(())
    }

    pub async fn get_connections(&self) -> Result<Vec<ConnectionView>> {
        let bytes = self
            .request_bytes(Method::GET, "/connections", None, Duration::from_secs(6))
            .await?;
        parse_connections_bytes(&bytes)
    }

    pub async fn close_connection(&self, id: &str) -> Result<()> {
        let encoded = encode_path_segment(id);
        let path = format!("/connections/{encoded}");
        self.request_bytes(Method::DELETE, &path, None, Duration::from_secs(5))
            .await?;
        Ok(())
    }

    pub async fn close_all_connections(&self) -> Result<()> {
        self.request_bytes(Method::DELETE, "/connections", None, Duration::from_secs(8))
            .await?;
        Ok(())
    }

    pub async fn get_cm_stats(&self) -> Result<CmStats> {
        let bytes = self
            .request_bytes(Method::GET, "/cm-stats", None, Duration::from_secs(3))
            .await?;
        parse_cm_stats_bytes(&bytes)
    }

    pub async fn get_proxy_addrs(&self) -> Result<BTreeMap<String, String>> {
        let bytes = self
            .request_bytes(Method::GET, "/cm-proxy-addrs", None, Duration::from_secs(4))
            .await?;
        parse_proxy_addrs_bytes(&bytes)
    }

    pub async fn get_buffered_logs(&self) -> Result<(u64, Vec<LogEntry>)> {
        let bytes = self
            .request_bytes(Method::GET, "/cm-logs", None, Duration::from_secs(4))
            .await?;
        parse_buffered_logs_bytes(&bytes)
    }

    pub async fn get_buffered_logs_since(
        &self,
        since_seq: u64,
    ) -> Result<(u64, Option<Vec<LogEntry>>)> {
        self.get_buffered_logs_since_with_limit(since_seq, MAX_LOG_ENTRIES)
            .await
    }

    pub async fn get_buffered_logs_since_with_limit(
        &self,
        since_seq: u64,
        max_entries: usize,
    ) -> Result<(u64, Option<Vec<LogEntry>>)> {
        let path = if since_seq > 0 {
            format!("/cm-logs?since={since_seq}")
        } else {
            "/cm-logs".to_string()
        };
        let bytes = self
            .request_bytes(Method::GET, &path, None, Duration::from_secs(4))
            .await?;
        parse_buffered_logs_since_bytes_with_limit(&bytes, max_entries)
    }

    /// Consumes a live Mihomo WebSocket telemetry stream (`/traffic`, `/memory`, `/logs`)
    /// until `stop_rx` signals `true` or the connection closes.
    pub async fn stream_ws_text<F>(
        &self,
        path_and_query: &str,
        stop_rx: &mut watch::Receiver<bool>,
        on_text: F,
    ) -> Result<()>
    where
        F: FnMut(&str),
    {
        if *stop_rx.borrow() {
            return Ok(());
        }
        match &self.endpoint {
            #[cfg(unix)]
            IpcEndpoint::UnixSocket(sock_path) => {
                let stream = tokio::time::timeout(
                    Duration::from_secs(4),
                    tokio::net::UnixStream::connect(sock_path),
                )
                .await
                .context("WebSocket Unix socket connect timeout")?
                .with_context(|| {
                    format!(
                        "WebSocket Unix socket connect failed: {}",
                        sock_path.display()
                    )
                })?;
                let ws_uri = format!("ws://localhost{path_and_query}");
                consume_ws_stream(stream, &ws_uri, self.secret.as_deref(), stop_rx, on_text).await
            }
            IpcEndpoint::Http(base_url) => {
                let parsed = url::Url::parse(base_url).context("invalid HTTP controller URL")?;
                let host = parsed
                    .host_str()
                    .unwrap_or("127.0.0.1")
                    .trim_matches(['[', ']']);
                let port = parsed.port_or_known_default().unwrap_or(9090);
                let ws_uri = format!("ws://{host}:{port}{path_and_query}");
                let tcp = tokio::time::timeout(
                    Duration::from_secs(4),
                    tokio::net::TcpStream::connect((host, port)),
                )
                .await
                .context("WebSocket TCP connect timeout")?
                .context("WebSocket TCP connect failed")?;
                consume_ws_stream(tcp, &ws_uri, self.secret.as_deref(), stop_rx, on_text).await
            }
        }
    }
}

async fn consume_ws_stream<S, F>(
    stream: S,
    ws_uri: &str,
    secret: Option<&str>,
    stop_rx: &mut watch::Receiver<bool>,
    mut on_text: F,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnMut(&str),
{
    let mut req = ws_uri
        .into_client_request()
        .context("failed to build WS handshake request")?;
    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {sec}")) {
            req.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
                hv,
            );
        }
    }
    let (mut ws_stream, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::client_async(req, stream),
    )
    .await
    .context("WS handshake timeout")?
    .context("WS handshake failed")?;

    if *stop_rx.borrow() {
        let _ = futures_util::SinkExt::close(&mut ws_stream).await;
        return Ok(());
    }

    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    let _ = futures_util::SinkExt::close(&mut ws_stream).await;
                    return Ok(());
                }
            }
            msg = ws_stream.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => on_text(text.as_str()),
                    Some(Ok(Message::Binary(bin))) => {
                        if let Ok(text) = std::str::from_utf8(&bin) {
                            on_text(text);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => anyhow::bail!("WS stream closed"),
                    Some(Ok(_)) => {}
                    Some(Err(err)) => return Err(err).context("WS read error"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn ipc_secret_is_256_bit_hex_and_unique() {
        let s1 = generate_ipc_secret();
        let s2 = generate_ipc_secret();
        assert_eq!(s1.len(), 64);
        assert!(s1.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(s1, s2);
    }

    #[tokio::test]
    async fn mihomo_http_client_attaches_bearer_auth_and_streams_delays() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_secret = "test-secret-token";

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let has_auth = req
                        .lines()
                        .any(|l| l.eq_ignore_ascii_case("authorization: Bearer test-secret-token"));
                    let body = if !has_auth {
                        let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    } else if req.starts_with("GET /version ") {
                        r#"{"version":"v1.19.0"}"#
                    } else {
                        r#"{"delay":58}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = MihomoClient::new(
            IpcEndpoint::Http(format!("http://{addr}")),
            Some(expected_secret.to_string()),
        );
        let ver = client.get_version().await.unwrap();
        assert_eq!(ver, "v1.19.0");

        let (tx, mut rx) = mpsc::unbounded_channel();
        client
            .test_group_delays_stream(
                vec!["HK-01".to_string(), "JP-01".to_string()],
                "https://www.gstatic.com/generate_204".to_string(),
                2000,
                DEFAULT_DELAY_CONCURRENCY,
                tx,
            )
            .await;

        let mut results = HashMap::new();
        while let Some((node, delay)) = rx.recv().await {
            results.insert(node, delay);
        }
        assert_eq!(results.get("HK-01"), Some(&Some(58)));
        assert_eq!(results.get("JP-01"), Some(&Some(58)));
        server.abort();
    }

    #[tokio::test]
    async fn hyper_http1_exchange_attaches_bearer_auth_over_stream() {
        let (client_io, mut server_io) = tokio::io::duplex(4096);
        let server_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let n = server_io.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(req.contains("authorization: Bearer unix-secret-64"));
            let body = r#"{"version":"v1.19.2"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            server_io.write_all(resp.as_bytes()).await.unwrap();
        });

        let (status, body) = hyper_http1_exchange(
            client_io,
            Method::GET,
            "/version",
            Some("unix-secret-64"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("v1.19.2"));
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn consume_ws_stream_sends_bearer_auth_and_receives_memory_and_log_frames() {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::handshake::server::{
            Request as WsReq, Response as WsResp,
        };

        let (client_io, server_io) = tokio::io::duplex(4096);
        let server_task = tokio::spawn(async move {
            let mut ws =
                tokio_tungstenite::accept_hdr_async(server_io, |req: &WsReq, resp: WsResp| {
                    let auth = req
                        .headers()
                        .get(tokio_tungstenite::tungstenite::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok());
                    assert_eq!(auth, Some("Bearer ws-secret-token"));
                    Ok(resp)
                })
                .await
                .expect("WS server handshake");

            ws.send(Message::Text(r#"{"inuse":25165824,"oslimit":0}"#.into()))
                .await
                .unwrap();
            ws.send(Message::Close(None)).await.unwrap();
        });

        let (_stop_tx, mut stop_rx) = watch::channel(false);
        let mut seen = Vec::new();
        let _ = consume_ws_stream(
            client_io,
            "ws://localhost/memory",
            Some("ws-secret-token"),
            &mut stop_rx,
            |text| seen.push(text.to_string()),
        )
        .await;

        assert_eq!(seen.len(), 1);
        assert_eq!(parse_memory_frame(&seen[0]), Some(25_165_824));
        server_task.await.unwrap();
    }
}
