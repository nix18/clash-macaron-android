use crate::ipc::{
    MAX_CLOSED_CONNECTIONS, MAX_LIVE_CONNECTIONS, MAX_LOG_ENTRIES, MAX_TRAFFIC_POINTS,
};
use anyhow::{Context, Result};
use cm_types::{
    ConnectionView, LogEntry, LogLevel, OutboundMode, ProxyGroupView, ProxyNodeView, RuleView,
    TrafficPoint, UiSnapshot,
};
use serde::de::{self, Deserializer, Visitor};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

/// Lightweight home telemetry snapshot served by `:vpn`'s `GET /cm-stats` endpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct CmStats {
    pub up: u64,
    pub down: u64,
    pub conns: usize,
    #[serde(alias = "inUse")]
    pub inuse: u64,
    #[serde(rename = "logSeq", alias = "log_seq")]
    pub log_seq: u64,
}

const fn default_true() -> bool {
    true
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_lossy_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    struct LossyStringVisitor;

    impl<'de> Visitor<'de> for LossyStringVisitor {
        type Value = String;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a string, number, or null")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.to_owned())
        }

        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(v)
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(v.to_string())
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(v.to_string())
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            Ok(v.to_string())
        }

        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(String::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(String::new())
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(String::new())
        }

        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            d.deserialize_any(self)
        }
    }

    deserializer.deserialize_any(LossyStringVisitor)
}

#[derive(Debug, Deserialize)]
struct RawProxyEntry {
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    proxy_type: String,
    #[serde(default = "default_true")]
    alive: bool,
    #[serde(default)]
    udp: bool,
    #[serde(default)]
    now: String,
    #[serde(default)]
    all: Option<Vec<String>>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    history: Vec<RawDelayHistory>,
    #[serde(rename = "provider-name", alias = "providerName", default)]
    provider_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawDelayHistory {
    #[serde(default)]
    delay: u32,
}

#[derive(Debug, Deserialize)]
struct RawProxiesEnvelope {
    #[serde(default)]
    proxies: HashMap<String, RawProxyEntry>,
}

impl RawProxyEntry {
    fn latest_delay(&self) -> Option<u32> {
        let d = self.history.last()?.delay;
        (d > 0).then_some(d)
    }
}

pub fn parse_proxies_bytes(
    bytes: &[u8],
    mode: OutboundMode,
    ordered_group_names: &[String],
) -> Result<Vec<ProxyGroupView>> {
    let parsed: RawProxiesEnvelope =
        serde_json::from_slice(bytes).context("failed to parse /proxies JSON")?;
    let entries = parsed.proxies;

    let mut group_keys = Vec::new();
    let mut seen = HashSet::new();

    for configured in ordered_group_names {
        if entries.get(configured).is_some_and(|e| e.all.is_some())
            && seen.insert(configured.clone())
        {
            group_keys.push(configured.clone());
        }
    }

    let mut extra_keys: Vec<String> = entries
        .iter()
        .filter(|(k, v)| v.all.is_some() && *k != "GLOBAL" && !seen.contains(*k))
        .map(|(k, _)| k.clone())
        .collect();
    extra_keys.sort();
    for k in extra_keys {
        seen.insert(k.clone());
        group_keys.push(k);
    }

    if entries.get("GLOBAL").is_some_and(|e| e.all.is_some()) && seen.insert("GLOBAL".to_string()) {
        if mode == OutboundMode::Global {
            group_keys.insert(0, "GLOBAL".to_string());
        } else {
            group_keys.push("GLOBAL".to_string());
        }
    }

    let mut groups = Vec::with_capacity(group_keys.len());
    for g_key in group_keys {
        let Some(g_entry) = entries.get(&g_key) else {
            continue;
        };
        let Some(children) = &g_entry.all else {
            continue;
        };
        let nodes = children
            .iter()
            .map(|child_name| {
                if let Some(ne) = entries.get(child_name) {
                    let mut view = ProxyNodeView::new(child_name.clone(), ne.proxy_type.clone());
                    view.alive = ne.alive;
                    view.delay_ms = ne.latest_delay();
                    view.udp = ne.udp;
                    view.provider_name = ne
                        .provider_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
                        .map(str::to_string);
                    view
                } else {
                    ProxyNodeView::new(child_name.clone(), "Unknown")
                }
            })
            .collect();

        groups.push(ProxyGroupView {
            name: if g_entry.name.is_empty() {
                g_key
            } else {
                g_entry.name.clone()
            },
            group_type: g_entry.proxy_type.clone(),
            now: g_entry.now.clone(),
            all: nodes,
            hidden: g_entry.hidden,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });
    }
    Ok(groups)
}

#[derive(Debug, Deserialize)]
struct RawRulesEnvelope {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    rules: Vec<RawRuleEntry>,
}

#[derive(Debug, Deserialize)]
struct RawRuleEntry {
    #[serde(default)]
    index: Option<usize>,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    rule_type: String,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    payload: String,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    proxy: String,
    #[serde(default)]
    extra: Option<RawRuleExtra>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRuleExtra {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    disabled: bool,
    #[serde(
        rename = "hitCount",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    hit_count: u64,
}

pub fn parse_rules_bytes(bytes: &[u8]) -> Result<Vec<RuleView>> {
    let parsed: RawRulesEnvelope =
        serde_json::from_slice(bytes).context("failed to parse /rules JSON")?;
    let mut out = Vec::with_capacity(parsed.rules.len());
    for (idx, item) in parsed.rules.into_iter().enumerate() {
        let extra = item.extra.unwrap_or_default();
        out.push(RuleView {
            index: item.index.unwrap_or(idx),
            rule_type: item.rule_type,
            payload: item.payload,
            proxy: item.proxy,
            disabled: extra.disabled,
            hit_count: extra.hit_count,
        });
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
struct RawConnectionsEnvelope {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    connections: Vec<RawConnectionEntry>,
}

#[derive(Debug, Deserialize)]
struct RawConnectionEntry {
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    id: String,
    #[serde(default)]
    metadata: Option<RawConnectionMeta>,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    rule: String,
    #[serde(
        rename = "rulePayload",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    rule_payload: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    chains: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    upload: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    download: u64,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    start: String,
}

#[derive(Debug, Default, Deserialize)]
struct RawConnectionMeta {
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    host: String,
    #[serde(
        rename = "sniffHost",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    sniff_host: String,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    process: String,
    #[serde(
        rename = "processPath",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    process_path: String,
    #[serde(
        rename = "destinationIP",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    destination_ip: String,
    #[serde(
        rename = "destinationPort",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    destination_port: String,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    network: String,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    conn_type: String,
}

pub fn parse_connections_bytes(bytes: &[u8]) -> Result<Vec<ConnectionView>> {
    let parsed: RawConnectionsEnvelope =
        serde_json::from_slice(bytes).context("failed to parse /connections JSON")?;
    let mut out = Vec::with_capacity(parsed.connections.len().min(MAX_LIVE_CONNECTIONS));
    for item in parsed.connections {
        if out.len() >= MAX_LIVE_CONNECTIONS {
            break;
        }
        if item.id.is_empty() {
            continue;
        }
        let meta = item.metadata.unwrap_or_default();
        let host = if meta.host.is_empty() {
            meta.sniff_host
        } else {
            meta.host
        };
        let process = if !meta.process.is_empty() {
            meta.process
        } else {
            meta.process_path
                .rsplit(['/', '\\'])
                .find(|s| !s.is_empty())
                .unwrap_or("-")
                .to_string()
        };

        out.push(ConnectionView {
            id: item.id,
            host,
            destination_ip: meta.destination_ip,
            destination_port: meta.destination_port,
            network: meta.network,
            conn_type: meta.conn_type,
            process,
            rule: item.rule,
            rule_payload: item.rule_payload,
            chains: item.chains,
            upload: item.upload,
            download: item.download,
            upload_speed: 0,
            download_speed: 0,
            start: item.start,
            closed: false,
        });
    }
    Ok(out)
}

/// Parses `:vpn`'s lightweight `GET /cm-stats` payload (`{"up":...,"down":...,"conns":...,"inuse":...,"logSeq":...}`).
pub fn parse_cm_stats_bytes(bytes: &[u8]) -> Result<CmStats> {
    serde_json::from_slice(bytes).context("failed to parse /cm-stats JSON")
}

/// Parses `:vpn`'s `GET /cm-proxy-addrs` payload (`{"<proxyName>":"<host:port>",...}`).
pub fn parse_proxy_addrs_bytes(bytes: &[u8]) -> Result<BTreeMap<String, String>> {
    serde_json::from_slice(bytes).context("failed to parse /cm-proxy-addrs JSON")
}

/// Pushes a traffic sample onto `UiSnapshot.traffic_history`, capped at [`MAX_TRAFFIC_POINTS`].
pub fn push_traffic_point_bounded(snap: &mut UiSnapshot, point: TrafficPoint) {
    snap.up_bps = point.up_bps;
    snap.down_bps = point.down_bps;
    let hist = Arc::make_mut(&mut snap.traffic_history);
    while hist.len() >= MAX_TRAFFIC_POINTS {
        hist.pop_front();
    }
    hist.push_back(point);
}

/// Pushes a log entry onto `UiSnapshot.logs`, capped at `max_entries`.
pub fn push_log_entry_bounded_with_limit(
    snap: &mut UiSnapshot,
    entry: LogEntry,
    max_entries: usize,
) {
    let limit = max_entries.max(1);
    let logs = Arc::make_mut(&mut snap.logs);
    while logs.len() >= limit {
        logs.pop_front();
    }
    logs.push_back(entry);
}

/// Pushes a log entry onto `UiSnapshot.logs`, capped at [`MAX_LOG_ENTRIES`].
pub fn push_log_entry_bounded(snap: &mut UiSnapshot, entry: LogEntry) {
    push_log_entry_bounded_with_limit(snap, entry, MAX_LOG_ENTRIES);
}

#[derive(Debug, Deserialize)]
struct RawMemoryFrame {
    #[serde(alias = "inUse")]
    inuse: Option<u64>,
}

/// Parses a single Mihomo WebSocket `/memory` JSON frame into current in-use bytes.
pub fn parse_memory_frame(raw_json: &str) -> Option<u64> {
    serde_json::from_str::<RawMemoryFrame>(raw_json).ok()?.inuse
}

#[derive(Debug, Deserialize)]
struct RawLogFrame {
    #[serde(rename = "type", default)]
    level: Option<String>,
    payload: Option<String>,
}

/// Parses a single Mihomo WebSocket `/logs` JSON line into a [`LogEntry`].
pub fn parse_log_frame(raw_json: &str, time_label: String) -> Option<LogEntry> {
    let frame: RawLogFrame = serde_json::from_str(raw_json).ok()?;
    let payload = frame.payload?;
    let level_str = frame.level.as_deref().unwrap_or("info");
    Some(LogEntry {
        time: time_label,
        level: LogLevel::from_mihomo_str(level_str),
        payload,
    })
}

#[derive(Debug, Deserialize)]
struct RawBufferedLogsEnvelope {
    seq: u64,
    #[serde(default)]
    unchanged: bool,
    #[serde(default)]
    logs: Option<Vec<RawBufferedLogEntry>>,
}

#[derive(Debug, Deserialize)]
struct RawBufferedLogEntry {
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    time: String,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    level: String,
    #[serde(default)]
    payload: Option<String>,
}

/// Parses `:vpn`'s authenticated `GET /cm-logs?since=<seq>` payload:
/// returns `(seq, None)` when `unchanged: true`, or `(seq, Some(entries))` capped at `max_entries`.
pub fn parse_buffered_logs_since_bytes_with_limit(
    bytes: &[u8],
    max_entries: usize,
) -> Result<(u64, Option<Vec<LogEntry>>)> {
    let limit = max_entries.max(1);
    let env: RawBufferedLogsEnvelope =
        serde_json::from_slice(bytes).context("failed to parse /cm-logs JSON")?;
    if env.unchanged {
        return Ok((env.seq, None));
    }
    let arr = env.logs.context("missing logs array in /cm-logs JSON")?;
    let mut out = Vec::with_capacity(arr.len().min(limit));
    for item in arr {
        let Some(payload) = item.payload else {
            continue;
        };
        if payload.trim().is_empty() {
            continue;
        }
        let level_str = if item.level.is_empty() {
            "info"
        } else {
            item.level.as_str()
        };
        out.push(LogEntry {
            time: item.time,
            level: LogLevel::from_mihomo_str(level_str),
            payload,
        });
    }
    if out.len() > limit {
        let drop_n = out.len() - limit;
        out.drain(0..drop_n);
    }
    Ok((env.seq, Some(out)))
}

/// Parses `:vpn`'s authenticated `GET /cm-logs?since=<seq>` payload:
/// returns `(seq, None)` when `unchanged: true`, or `(seq, Some(entries))` capped at [`MAX_LOG_ENTRIES`].
pub fn parse_buffered_logs_since_bytes(bytes: &[u8]) -> Result<(u64, Option<Vec<LogEntry>>)> {
    parse_buffered_logs_since_bytes_with_limit(bytes, MAX_LOG_ENTRIES)
}

/// Parses the `:vpn` authenticated `/cm-logs` ring-buffer JSON payload (`{"seq":N,"logs":[...]}`).
pub fn parse_buffered_logs_bytes(bytes: &[u8]) -> Result<(u64, Vec<LogEntry>)> {
    let (seq, entries) = parse_buffered_logs_since_bytes(bytes)?;
    Ok((seq, entries.unwrap_or_default()))
}

/// Stateful per-connection throughput calculator and bounded closed-connection tracker.
#[derive(Debug, Default)]
pub struct ConnectionTracker {
    prev_totals: HashMap<String, (u64, u64, Instant)>,
    prev_active: Vec<ConnectionView>,
    closed_ring: VecDeque<ConnectionView>,
}

impl ConnectionTracker {
    pub fn reset(&mut self) {
        self.prev_totals.clear();
        self.prev_active.clear();
        self.closed_ring.clear();
    }

    /// Drops retained closed-connection history to release RAM when Diagnostics closes.
    pub fn clear_closed(&mut self) {
        self.closed_ring.clear();
    }

    /// Reconciles active connections, computing `upload_speed`/`download_speed` and retaining up to
    /// [`MAX_CLOSED_CONNECTIONS`] recently closed connections at the tail of the returned list.
    pub fn reconcile(
        &mut self,
        mut active: Vec<ConnectionView>,
        now: Instant,
    ) -> Vec<ConnectionView> {
        let mut next_totals = HashMap::with_capacity(active.len());
        let mut active_ids = HashSet::with_capacity(active.len());

        for conn in &mut active {
            active_ids.insert(conn.id.clone());
            if let Some(&(prev_up, prev_down, prev_at)) = self.prev_totals.get(&conn.id) {
                let dt = now.saturating_duration_since(prev_at).as_secs_f64();
                if dt >= 0.05 {
                    conn.upload_speed =
                        ((conn.upload.saturating_sub(prev_up)) as f64 / dt).round() as u64;
                    conn.download_speed =
                        ((conn.download.saturating_sub(prev_down)) as f64 / dt).round() as u64;
                    next_totals.insert(conn.id.clone(), (conn.upload, conn.download, now));
                } else {
                    next_totals.insert(conn.id.clone(), (prev_up, prev_down, prev_at));
                }
            } else {
                next_totals.insert(conn.id.clone(), (conn.upload, conn.download, now));
            }
        }

        // Drop any previously recorded closed entry whose ID is active again
        // (e.g., after a truncated >MAX_LIVE_CONNECTIONS snapshot).
        self.closed_ring.retain(|c| !active_ids.contains(&c.id));

        // When the live snapshot hit MAX_LIVE_CONNECTIONS, missing IDs may simply
        // be omitted from Go's unordered map truncation rather than actually closed.
        let truncated = active.len() >= MAX_LIVE_CONNECTIONS;
        for mut prev in self.prev_active.drain(..) {
            if !truncated && !active_ids.contains(&prev.id) {
                prev.closed = true;
                prev.upload_speed = 0;
                prev.download_speed = 0;
                while self.closed_ring.len() >= MAX_CLOSED_CONNECTIONS {
                    self.closed_ring.pop_front();
                }
                self.closed_ring.push_back(prev);
            }
        }

        self.prev_totals = next_totals;
        self.prev_active = active.clone();

        let mut combined = active;
        combined.extend(self.closed_ring.iter().rev().cloned());
        combined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_parsers_handle_connections_rules_stats_addrs_and_logs() {
        let stats_raw = br#"{"up":1024,"down":8192,"conns":12,"inuse":33554432,"logSeq":45}"#;
        let stats = parse_cm_stats_bytes(stats_raw).unwrap();
        assert_eq!(
            stats,
            CmStats {
                up: 1024,
                down: 8192,
                conns: 12,
                inuse: 33_554_432,
                log_seq: 45,
            }
        );
        // Empty JSON object from mock servers must NOT masquerade as valid /cm-stats
        assert!(parse_cm_stats_bytes(b"{}").is_err());

        let addrs_raw = br#"{"HK-01":"1.2.3.4:443","JP-02":"[2001:db8::1]:8443"}"#;
        let addrs = parse_proxy_addrs_bytes(addrs_raw).unwrap();
        assert_eq!(addrs.get("HK-01").map(String::as_str), Some("1.2.3.4:443"));
        assert_eq!(
            addrs.get("JP-02").map(String::as_str),
            Some("[2001:db8::1]:8443")
        );

        let rules_raw = br#"{"rules":[{"type":"DomainSuffix","payload":"github.com","proxy":"PROXY","extra":{"disabled":true,"hitCount":9}},{"index":5,"type":"Match","payload":"","proxy":"DIRECT","extra":null}]}"#;
        let rules = parse_rules_bytes(rules_raw).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].index, 0);
        assert!(rules[0].disabled);
        assert_eq!(rules[0].hit_count, 9);
        assert_eq!(rules[1].index, 5);
        assert!(!rules[1].disabled);

        let conns_raw = br#"{"connections":[{"id":"c1","metadata":{"host":"","sniffHost":"api.example.com","destinationIP":"93.184.216.34","destinationPort":443,"network":"tcp","type":"TUN","process":"","processPath":"/data/app/com.demo/bin/app"},"rule":"Match","rulePayload":"","chains":["PROXY","HK-01"],"upload":100,"download":200,"start":"2026-01-01T00:00:00Z"},{"id":"","metadata":{}}]}"#;
        let conns = parse_connections_bytes(conns_raw).unwrap();
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].host, "api.example.com");
        assert_eq!(conns[0].destination_port, "443");
        assert_eq!(conns[0].process, "app");
        assert_eq!(conns[0].chains, vec!["PROXY", "HK-01"]);

        // Null connections/rules arrays from Go nil slices deserialize cleanly
        assert!(parse_connections_bytes(br#"{"connections":null}"#)
            .unwrap()
            .is_empty());
        assert!(parse_rules_bytes(br#"{"rules":null}"#).unwrap().is_empty());

        // Incremental /cm-logs?since=<seq> unchanged vs updated
        let unchanged = parse_buffered_logs_since_bytes(br#"{"seq":45,"unchanged":true}"#).unwrap();
        assert_eq!(unchanged, (45, None));

        let changed = parse_buffered_logs_since_bytes(
            br#"{"seq":46,"unchanged":false,"logs":[{"time":"12:00:00","type":"warning","payload":"hello"},{"time":"12:00:01","type":"info","payload":"   "}]}"#,
        )
        .unwrap();
        assert_eq!(changed.0, 46);
        let entries = changed.1.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].level, LogLevel::Warning);
        assert_eq!(entries[0].payload, "hello");

        assert!(parse_buffered_logs_since_bytes(b"{}").is_err());

        // Connection parser caps abnormal bursts at MAX_LIVE_CONNECTIONS to protect UI RAM.
        let mut many_items = Vec::with_capacity(MAX_LIVE_CONNECTIONS + 50);
        for i in 0..(MAX_LIVE_CONNECTIONS + 50) {
            many_items.push(format!(r#"{{"id":"c{i}","metadata":{{}}}}"#));
        }
        let burst_json = format!(r#"{{"connections":[{}]}}"#, many_items.join(","));
        let burst_conns = parse_connections_bytes(burst_json.as_bytes()).unwrap();
        assert_eq!(burst_conns.len(), MAX_LIVE_CONNECTIONS);

        // Truncated snapshots must not flood closed_ring with false-closed entries.
        let mut tracker = ConnectionTracker::default();
        let t0 = Instant::now();
        let _ = tracker.reconcile(burst_conns.clone(), t0);
        let shifted: Vec<ConnectionView> = (1..=MAX_LIVE_CONNECTIONS)
            .map(|i| ConnectionView {
                id: format!("c{i}"),
                ..burst_conns[0].clone()
            })
            .collect();
        let after_truncated = tracker.reconcile(shifted, t0 + std::time::Duration::from_secs(1));
        assert!(after_truncated.iter().all(|c| !c.closed));
    }
}
