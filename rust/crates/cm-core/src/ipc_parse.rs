use crate::ipc::{MAX_CLOSED_CONNECTIONS, MAX_LOG_ENTRIES, MAX_TRAFFIC_POINTS};
use anyhow::{Context, Result};
use cm_types::{
    ConnectionView, LogEntry, LogLevel, OutboundMode, ProxyGroupView, ProxyNodeView, RuleView,
    TrafficPoint, UiSnapshot,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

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

const fn default_true() -> bool {
    true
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

fn value_as_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn parse_rules_bytes(bytes: &[u8]) -> Result<Vec<RuleView>> {
    let root: Value = serde_json::from_slice(bytes).context("failed to parse /rules JSON")?;
    let Some(Value::Array(arr)) = root.get("rules") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(idx);
        let extra = item.get("extra").and_then(Value::as_object);
        let disabled = extra
            .and_then(|e| e.get("disabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let hit_count = extra
            .and_then(|e| e.get("hitCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        out.push(RuleView {
            index,
            rule_type: value_as_string(item.get("type")),
            payload: value_as_string(item.get("payload")),
            proxy: value_as_string(item.get("proxy")),
            disabled,
            hit_count,
        });
    }
    Ok(out)
}

pub fn parse_connections_bytes(bytes: &[u8]) -> Result<Vec<ConnectionView>> {
    let root: Value = serde_json::from_slice(bytes).context("failed to parse /connections JSON")?;
    let Some(Value::Array(arr)) = root.get("connections") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = value_as_string(item.get("id"));
        if id.is_empty() {
            continue;
        }
        let meta = item.get("metadata");
        let host = {
            let h = value_as_string(meta.and_then(|m| m.get("host")));
            if h.is_empty() {
                value_as_string(meta.and_then(|m| m.get("sniffHost")))
            } else {
                h
            }
        };
        let process = {
            let p = value_as_string(meta.and_then(|m| m.get("process")));
            if !p.is_empty() {
                p
            } else {
                let path = value_as_string(meta.and_then(|m| m.get("processPath")));
                path.rsplit(['/', '\\'])
                    .find(|s| !s.is_empty())
                    .unwrap_or("-")
                    .to_string()
            }
        };
        let chains = item
            .get("chains")
            .and_then(Value::as_array)
            .map(|c| {
                c.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        out.push(ConnectionView {
            id,
            host,
            destination_ip: value_as_string(meta.and_then(|m| m.get("destinationIP"))),
            destination_port: value_as_string(meta.and_then(|m| m.get("destinationPort"))),
            network: value_as_string(meta.and_then(|m| m.get("network"))),
            conn_type: value_as_string(meta.and_then(|m| m.get("type"))),
            process,
            rule: value_as_string(item.get("rule")),
            rule_payload: value_as_string(item.get("rulePayload")),
            chains,
            upload: item.get("upload").and_then(Value::as_u64).unwrap_or(0),
            download: item.get("download").and_then(Value::as_u64).unwrap_or(0),
            upload_speed: 0,
            download_speed: 0,
            start: value_as_string(item.get("start")),
            closed: false,
        });
    }
    Ok(out)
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

/// Pushes a log entry onto `UiSnapshot.logs`, capped at [`MAX_LOG_ENTRIES`].
pub fn push_log_entry_bounded(snap: &mut UiSnapshot, entry: LogEntry) {
    let logs = Arc::make_mut(&mut snap.logs);
    while logs.len() >= MAX_LOG_ENTRIES {
        logs.pop_front();
    }
    logs.push_back(entry);
}

/// Parses a single Mihomo WebSocket `/memory` JSON frame into current in-use bytes.
pub fn parse_memory_frame(raw_json: &str) -> Option<u64> {
    let val: Value = serde_json::from_str(raw_json).ok()?;
    val.get("inuse")
        .or_else(|| val.get("inUse"))
        .and_then(Value::as_u64)
}

/// Parses a single Mihomo WebSocket `/logs` JSON line into a [`LogEntry`].
pub fn parse_log_frame(raw_json: &str, time_label: String) -> Option<LogEntry> {
    let val: Value = serde_json::from_str(raw_json).ok()?;
    let payload = val.get("payload").and_then(Value::as_str)?.to_string();
    let level_str = val.get("type").and_then(Value::as_str).unwrap_or("info");
    Some(LogEntry {
        time: time_label,
        level: LogLevel::from_mihomo_str(level_str),
        payload,
    })
}

/// Parses the `:vpn` authenticated `/cm-logs` ring-buffer JSON payload (`{"seq":N,"logs":[...]}`).
pub fn parse_buffered_logs_bytes(bytes: &[u8]) -> Result<(u64, Vec<LogEntry>)> {
    let root: Value = serde_json::from_slice(bytes).context("failed to parse /cm-logs JSON")?;
    let seq = root
        .get("seq")
        .and_then(Value::as_u64)
        .context("missing seq in /cm-logs JSON")?;
    let arr = root
        .get("logs")
        .and_then(Value::as_array)
        .context("missing logs array in /cm-logs JSON")?;
    let mut out = Vec::with_capacity(arr.len().min(MAX_LOG_ENTRIES));
    for item in arr {
        let Some(payload) = item.get("payload").and_then(Value::as_str) else {
            continue;
        };
        if payload.trim().is_empty() {
            continue;
        }
        let time = item
            .get("time")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let level_str = item.get("type").and_then(Value::as_str).unwrap_or("info");
        out.push(LogEntry {
            time,
            level: LogLevel::from_mihomo_str(level_str),
            payload: payload.to_string(),
        });
    }
    if out.len() > MAX_LOG_ENTRIES {
        let drop_n = out.len() - MAX_LOG_ENTRIES;
        out.drain(0..drop_n);
    }
    Ok((seq, out))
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

        for mut prev in self.prev_active.drain(..) {
            if !active_ids.contains(&prev.id) {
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
