use crate::dirs;
use crate::sub_convert::looks_like_clash_yaml;
use anyhow::{Context, Result};
use cm_types::{
    AppConfig, ControledMihomoConfig, ProfileConfig, ProxyGroupView, ProxyNodeView, RuleView,
};
use serde_yaml_ng::{Mapping, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const FALLBACK_DEFAULT_NAMESERVERS: &[&str] = &["223.5.5.5", "119.29.29.29", "1.1.1.1"];
const FALLBACK_DOH_NAMESERVERS: &[&str] = &[
    "https://doh.pub/dns-query",
    "https://dns.alidns.com/dns-query",
    "https://1.1.1.1/dns-query",
];
const DEFAULT_FAKE_IP_FILTER: &[&str] = &[
    "*.lan",
    "*.local",
    "time.*.com",
    "ntp.*.com",
    "stun.*.*",
    "+.msftconnecttest.com",
    "+.msftncsi.com",
];
// Guard against Android netd Private DNS (DoT :853) or other non-53 probes to
// the TUN interface subnet looping back into tun0 via LAN/DIRECT rules.
const TUN_LOOP_GUARD_RULES: &[&str] = &[
    "IP-CIDR,172.19.0.0/30,REJECT,no-resolve",
    "IP-CIDR6,fdfe:dcba:9876::/126,REJECT,no-resolve",
];

fn ykey(s: &str) -> Value {
    Value::String(s.to_string())
}

fn trim_angle_wrap(raw: &str) -> &str {
    if raw.starts_with('<') && raw.ends_with('>') && raw.len() >= 2 {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

/// Deeply merges `patch` into `target`, supporting Clash Party override modifiers:
/// `<key>` wrapper unwrapping, `key!` replacement, `+key` prepend, and `key+` append.
pub fn deep_merge_yaml(target: &mut Value, patch: Value, is_override: bool) {
    let Value::Mapping(patch_map) = patch else {
        *target = patch;
        return;
    };

    if !matches!(target, Value::Mapping(_)) {
        *target = Value::Mapping(Mapping::new());
    }
    let Value::Mapping(target_map) = target else {
        return;
    };

    for (raw_k, v) in patch_map {
        let Some(key_str) = raw_k.as_str() else {
            target_map.insert(raw_k, v);
            continue;
        };

        match v {
            Value::Mapping(sub_patch) => {
                if let Some(stripped) = key_str.strip_suffix('!') {
                    let clean_key = trim_angle_wrap(stripped);
                    target_map.insert(ykey(clean_key), Value::Mapping(sub_patch));
                } else {
                    let clean_key = trim_angle_wrap(key_str);
                    let entry = target_map
                        .entry(ykey(clean_key))
                        .or_insert_with(|| Value::Mapping(Mapping::new()));
                    deep_merge_yaml(entry, Value::Mapping(sub_patch), is_override);
                }
            }
            Value::Sequence(patch_seq) => {
                if is_override && key_str.starts_with('+') && key_str.len() > 1 {
                    let clean_key = trim_angle_wrap(&key_str[1..]);
                    let mut combined = patch_seq;
                    if let Some(Value::Sequence(existing)) = target_map.remove(clean_key) {
                        combined.extend(existing);
                    }
                    target_map.insert(ykey(clean_key), Value::Sequence(combined));
                } else if is_override && key_str.ends_with('+') && key_str.len() > 1 {
                    let clean_key = trim_angle_wrap(&key_str[..key_str.len() - 1]);
                    let mut combined = match target_map.remove(clean_key) {
                        Some(Value::Sequence(existing)) => existing,
                        _ => Vec::new(),
                    };
                    combined.extend(patch_seq);
                    target_map.insert(ykey(clean_key), Value::Sequence(combined));
                } else {
                    let clean_key = trim_angle_wrap(key_str);
                    target_map.insert(ykey(clean_key), Value::Sequence(patch_seq));
                }
            }
            scalar => {
                let clean_key = trim_angle_wrap(key_str);
                target_map.insert(ykey(clean_key), scalar);
            }
        }
    }
}

/// Minimal valid Mihomo skeleton when no profile has been imported yet.
pub fn build_skeleton_profile() -> Value {
    let mut root = Mapping::new();
    root.insert(ykey("proxies"), Value::Sequence(Vec::new()));

    let mut proxy_group = Mapping::new();
    proxy_group.insert(ykey("name"), ykey("PROXY"));
    proxy_group.insert(ykey("type"), ykey("select"));
    proxy_group.insert(
        ykey("proxies"),
        Value::Sequence(vec![ykey("DIRECT"), ykey("REJECT")]),
    );

    root.insert(
        ykey("proxy-groups"),
        Value::Sequence(vec![Value::Mapping(proxy_group)]),
    );
    root.insert(ykey("rules"), Value::Sequence(vec![ykey("MATCH,DIRECT")]));
    Value::Mapping(root)
}

fn parse_profile_yaml(raw: &str, label: &str) -> Result<Value> {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
    if clean.is_empty() {
        anyhow::bail!("profile '{label}' is empty");
    }
    let parsed: Value = serde_yaml_ng::from_str(clean)
        .with_context(|| format!("failed to parse YAML '{label}'"))?;
    match parsed {
        Value::Mapping(_) => Ok(parsed),
        _ => anyhow::bail!("profile '{label}' top-level YAML node must be a mapping"),
    }
}

fn is_system_dns_entry(entry: &str) -> bool {
    let lower = entry.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "system"
        || lower == "dhcp://system"
        || lower.starts_with("system://")
}

fn filter_explicit_dns_entries(val: Option<&Value>) -> Vec<Value> {
    let Some(Value::Sequence(seq)) = val else {
        return Vec::new();
    };
    seq.iter()
        .filter(|v| v.as_str().is_some_and(|s| !is_system_dns_entry(s)))
        .cloned()
        .collect()
}

fn enforce_android_safe_dns(root: &mut Mapping, ipv6: bool) {
    let dns_entry = root
        .entry(ykey("dns"))
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    if !matches!(dns_entry, Value::Mapping(_)) {
        *dns_entry = Value::Mapping(Mapping::new());
    }
    let Value::Mapping(dns_map) = dns_entry else {
        return;
    };

    let explicit_default = filter_explicit_dns_entries(dns_map.get("default-nameserver"));
    let explicit_main = filter_explicit_dns_entries(dns_map.get("nameserver"));

    if explicit_default.is_empty() {
        dns_map.insert(
            ykey("default-nameserver"),
            Value::Sequence(
                FALLBACK_DEFAULT_NAMESERVERS
                    .iter()
                    .map(|s| ykey(s))
                    .collect(),
            ),
        );
    } else {
        dns_map.insert(
            ykey("default-nameserver"),
            Value::Sequence(explicit_default),
        );
    }

    if explicit_main.is_empty() {
        dns_map.insert(
            ykey("nameserver"),
            Value::Sequence(FALLBACK_DOH_NAMESERVERS.iter().map(|s| ykey(s)).collect()),
        );
    } else {
        dns_map.insert(ykey("nameserver"), Value::Sequence(explicit_main));
    }

    // Ensure DNS is enabled whenever fallback was required or not explicitly disabled.
    if !dns_map.contains_key("enable") {
        dns_map.insert(ykey("enable"), Value::Bool(true));
    }
    dns_map
        .entry(ykey("enhanced-mode"))
        .or_insert_with(|| ykey("fake-ip"));
    dns_map
        .entry(ykey("fake-ip-range"))
        .or_insert_with(|| ykey("198.18.0.1/16"));
    let has_fake_ip_filter = matches!(
        dns_map.get("fake-ip-filter"),
        Some(Value::Sequence(seq)) if !seq.is_empty()
    );
    if !has_fake_ip_filter {
        dns_map.insert(
            ykey("fake-ip-filter"),
            Value::Sequence(DEFAULT_FAKE_IP_FILTER.iter().map(|s| ykey(s)).collect()),
        );
    }
    dns_map.insert(ykey("ipv6"), Value::Bool(ipv6));
}

fn synthesize_android_runtime_doc(
    mut doc: Value,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    ipc_secret: Option<&str>,
) -> Result<String> {
    let mut controlled_val =
        serde_yaml_ng::to_value(mihomo_cfg).context("failed to serialize ControledMihomoConfig")?;
    if let Value::Mapping(ref mut ctrl_map) = controlled_val {
        ctrl_map.remove("external-controller");
        ctrl_map.remove("secret");
    }
    deep_merge_yaml(&mut doc, controlled_val, false);

    if let Value::Mapping(ref mut root) = doc {
        // Always disable TCP external-controller on Android/mobile; IPC runs exclusively on Unix socket.
        root.insert(ykey("external-controller"), ykey(""));
        root.remove("external-controller-tls");
        root.remove("external-controller-cors");
        root.remove("external-controller-unix");
        root.remove("external-controller-pipe");
        root.remove("external-doh-server");
        root.remove("external-ui");
        root.remove("external-ui-url");
        root.remove("external-ui-name");
        // Strip root-only / redundant legacy inbound ports & Linux netfilter hooks on Android.
        root.remove("port");
        root.remove("socks-port");
        root.remove("redir-port");
        root.remove("tproxy-port");
        root.remove("ebpf");
        root.remove("iptables");
        root.remove("routing-mark");
        root.remove("interface-name");

        if let Some(sec) = ipc_secret.map(str::trim).filter(|s| !s.is_empty()) {
            root.insert(ykey("secret"), ykey(sec));
        } else {
            root.remove("secret");
        }

        // Core runtime toggles synced from AppConfig & ControledMihomoConfig
        root.insert(
            ykey("mixed-port"),
            Value::Number(u64::from(app_cfg.mixed_port).into()),
        );
        root.insert(ykey("allow-lan"), Value::Bool(app_cfg.allow_lan));
        root.insert(
            ykey("bind-address"),
            ykey(if app_cfg.allow_lan { "*" } else { "127.0.0.1" }),
        );
        root.insert(ykey("ipv6"), Value::Bool(app_cfg.ipv6));
        root.insert(ykey("mode"), ykey(mihomo_cfg.mode.as_api_str()));
        root.insert(ykey("geo-auto-update"), Value::Bool(false));
        root.insert(ykey("geodata-mode"), Value::Bool(false));
        root.insert(ykey("geodata-loader"), ykey("memconservative"));
        root.insert(ykey("find-process-mode"), ykey("strict"));
        // Default to China-reachable jsDelivr CDN mirrors when profile doesn't specify custom geox-url.
        if !root.contains_key("geox-url") {
            let mut geox = Mapping::new();
            geox.insert(
                ykey("geoip"),
                ykey("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat"),
            );
            geox.insert(
                ykey("geosite"),
                ykey("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat"),
            );
            geox.insert(
                ykey("mmdb"),
                ykey("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb"),
            );
            geox.insert(
                ykey("asn"),
                ykey("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb"),
            );
            root.insert(ykey("geox-url"), Value::Mapping(geox));
        }

        // Android VpnService owns the TUN device & routing; strictly disable Mihomo's self-managed
        // TUN so live `PUT /configs?force=true` never tries to open `/dev/net/tun` on Android.
        let tun_entry = root
            .entry(ykey("tun"))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        if !matches!(tun_entry, Value::Mapping(_)) {
            *tun_entry = Value::Mapping(Mapping::new());
        }
        if let Value::Mapping(ref mut tun_map) = tun_entry {
            tun_map.insert(ykey("enable"), Value::Bool(false));
            tun_map.insert(ykey("auto-route"), Value::Bool(false));
            tun_map.insert(ykey("auto-detect-interface"), Value::Bool(false));
            tun_map
                .entry(ykey("stack"))
                .or_insert_with(|| ykey("gvisor"));
            tun_map
                .entry(ykey("dns-hijack"))
                .or_insert_with(|| Value::Sequence(vec![ykey("any:53")]));
        }

        // Persist selected proxy nodes & fake-ip mappings inside Mihomo's cache.db across restarts.
        let profile_entry = root
            .entry(ykey("profile"))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        if !matches!(profile_entry, Value::Mapping(_)) {
            *profile_entry = Value::Mapping(Mapping::new());
        }
        if let Value::Mapping(ref mut prof_map) = profile_entry {
            prof_map.insert(ykey("store-selected"), Value::Bool(true));
            prof_map.insert(ykey("store-fake-ip"), Value::Bool(true));
        }

        // Inject reliable IP/DoH fallback DNS so Android never stalls without /etc/resolv.conf
        enforce_android_safe_dns(root, app_cfg.ipv6);

        let normalized_level = match mihomo_cfg.log_level.trim().to_ascii_lowercase().as_str() {
            "debug" => "debug",
            "warn" | "warning" => "warning",
            "err" | "error" => "error",
            "silent" => "silent",
            _ => "info",
        };
        root.insert(ykey("log-level"), ykey(normalized_level));

        let mut guarded_rules: Vec<Value> = TUN_LOOP_GUARD_RULES.iter().map(|r| ykey(r)).collect();
        match root.remove("rules") {
            Some(Value::Sequence(existing)) => {
                for entry in existing {
                    let is_dup = entry.as_str().is_some_and(|s| {
                        let trimmed = s.trim();
                        TUN_LOOP_GUARD_RULES
                            .iter()
                            .any(|g| trimmed.eq_ignore_ascii_case(g))
                    });
                    if !is_dup {
                        guarded_rules.push(entry);
                    }
                }
            }
            _ => {
                guarded_rules.push(ykey("MATCH,DIRECT"));
            }
        }
        root.insert(ykey("rules"), Value::Sequence(guarded_rules));
    }

    serde_yaml_ng::to_string(&doc).context("failed to serialize compiled Android Mihomo config")
}

const TOLERANT_STRIPPED_TOP_KEYS: &[&str] = &[
    "external-controller",
    "external-controller-tls",
    "external-controller-cors",
    "external-controller-unix",
    "external-controller-pipe",
    "external-doh-server",
    "external-ui",
    "external-ui-url",
    "external-ui-name",
    "port",
    "socks-port",
    "redir-port",
    "tproxy-port",
    "ebpf",
    "iptables",
    "routing-mark",
    "interface-name",
    "secret",
    "mixed-port",
    "allow-lan",
    "bind-address",
    "ipv6",
    "mode",
    "log-level",
    "profile",
    "geo-auto-update",
    "geodata-mode",
    "geodata-loader",
    "find-process-mode",
    "tun",
];

fn top_level_yaml_key(line: &str) -> Option<&str> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
        return None;
    }
    let (key, _) = trimmed.split_once(':')?;
    let clean = key.trim().trim_matches('"').trim_matches('\'');
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn push_default_fake_ip_filter(out: &mut String, indent: &str) {
    out.push_str(indent);
    out.push_str("fake-ip-filter:\n");
    for entry in DEFAULT_FAKE_IP_FILTER {
        out.push_str(indent);
        out.push_str("  - '");
        out.push_str(entry);
        out.push_str("'\n");
    }
}

fn push_tun_loop_guard_rules(out: &mut String, indent: &str) {
    for rule in TUN_LOOP_GUARD_RULES {
        out.push_str(indent);
        out.push_str("- ");
        out.push_str(rule);
        out.push('\n');
    }
}

/// Strips a trailing `# ...` YAML comment outside single/double quotes.
fn strip_yaml_inline_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        match b {
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'#' if idx == 0 || bytes[idx - 1].is_ascii_whitespace() => {
                return value[..idx].trim_end();
            }
            _ => {}
        }
    }
    value.trim_end()
}

/// Injects `TUN_LOOP_GUARD_RULES` at the front of a YAML flow sequence (`[...]` or `[`).
/// Returns `Some(rewritten_fragment)` when `flow` begins with `[`.
fn inject_guard_into_flow_rules(flow: &str) -> Option<String> {
    let trimmed = strip_yaml_inline_comment(flow).trim();
    let after_open = trimmed.strip_prefix('[')?;
    let mut guard_items = String::new();
    for (i, rule) in TUN_LOOP_GUARD_RULES.iter().enumerate() {
        if i > 0 {
            guard_items.push_str(", ");
        }
        guard_items.push('"');
        guard_items.push_str(rule);
        guard_items.push('"');
    }
    if let Some(inner) = after_open.strip_suffix(']') {
        let inner_trimmed = inner.trim();
        if inner_trimmed.is_empty() {
            Some(format!("[{guard_items}]"))
        } else {
            Some(format!("[{guard_items}, {inner_trimmed}]"))
        }
    } else {
        // Multi-line flow sequence starting with `[`
        let rest = after_open.trim();
        if rest.is_empty() {
            Some(format!("[{guard_items},"))
        } else {
            Some(format!("[{guard_items}, {rest}"))
        }
    }
}

/// Tolerant fallback runtime synthesis for Clash/Mihomo YAMLs that Go `yaml.v3` accepts
/// (e.g., duplicate keys or YAML 1.1 quirks) when strict `serde_yaml_ng` fails.
fn synthesize_tolerant_android_runtime_yaml(
    raw_yaml: &str,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    ipc_secret: Option<&str>,
) -> String {
    let clean = raw_yaml.strip_prefix('\u{feff}').unwrap_or(raw_yaml);
    let mut kept = String::with_capacity(clean.len() + 768);
    let mut skipping_block = false;
    let mut has_dns_block = false;
    let mut in_dns_block = false;
    let mut has_fake_ip_filter_in_dns = false;
    let mut dns_child_indent: Option<String> = None;
    let mut has_rules_block = false;
    let mut pending_rules_guard_inject = false;

    for line in clean.lines() {
        if let Some(key) = top_level_yaml_key(line) {
            if pending_rules_guard_inject {
                push_tun_loop_guard_rules(&mut kept, "  ");
                pending_rules_guard_inject = false;
            }
            if in_dns_block && !has_fake_ip_filter_in_dns {
                push_default_fake_ip_filter(&mut kept, dns_child_indent.as_deref().unwrap_or("  "));
                has_fake_ip_filter_in_dns = true;
            }
            in_dns_block = key == "dns";
            if in_dns_block {
                has_dns_block = true;
                dns_child_indent = None;
            }
            if TOLERANT_STRIPPED_TOP_KEYS.contains(&key) {
                skipping_block = true;
                continue;
            }
            skipping_block = false;
            if key == "rules" {
                has_rules_block = true;
                let after_colon = line
                    .split_once(':')
                    .map(|(_, rest)| strip_yaml_inline_comment(rest).trim())
                    .unwrap_or("");
                let (anchor_prefix, value_part) = if after_colon.starts_with('&') {
                    match after_colon.find(char::is_whitespace) {
                        Some(idx) => (Some(&after_colon[..idx]), after_colon[idx..].trim_start()),
                        None => (Some(after_colon), ""),
                    }
                } else {
                    (None, after_colon)
                };
                if value_part.is_empty() {
                    pending_rules_guard_inject = true;
                } else if value_part.eq_ignore_ascii_case("null") || value_part == "~" {
                    if let Some(anchor) = anchor_prefix {
                        kept.push_str("rules: ");
                        kept.push_str(anchor);
                        kept.push('\n');
                    } else {
                        kept.push_str("rules:\n");
                    }
                    push_tun_loop_guard_rules(&mut kept, "  ");
                    kept.push_str("  - MATCH,DIRECT\n");
                    continue;
                } else if let Some(rewritten) = inject_guard_into_flow_rules(value_part) {
                    kept.push_str("rules: ");
                    if let Some(anchor) = anchor_prefix {
                        kept.push_str(anchor);
                        kept.push(' ');
                    }
                    kept.push_str(&rewritten);
                    kept.push('\n');
                    continue;
                }
            }
        } else if skipping_block {
            if line.starts_with(' ') || line.starts_with('\t') || line.trim().is_empty() {
                continue;
            }
            skipping_block = false;
        } else {
            if pending_rules_guard_inject {
                let trimmed = line.trim_start();
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    let indent_len = line.len() - trimmed.len();
                    let indent = &line[..indent_len];
                    if trimmed.starts_with('-') {
                        push_tun_loop_guard_rules(&mut kept, indent);
                        pending_rules_guard_inject = false;
                    } else if let Some(rewritten) = inject_guard_into_flow_rules(trimmed) {
                        kept.push_str(indent);
                        kept.push_str(&rewritten);
                        kept.push('\n');
                        pending_rules_guard_inject = false;
                        continue;
                    } else {
                        pending_rules_guard_inject = false;
                    }
                }
            }
            if in_dns_block {
                let trimmed = line.trim_start();
                if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with('-') {
                    let indent_len = line.len() - trimmed.len();
                    if indent_len > 0 && dns_child_indent.is_none() {
                        dns_child_indent = Some(line[..indent_len].to_string());
                    }
                    if let Some((sub_key, _)) = trimmed.split_once(':') {
                        let clean_sub = sub_key.trim().trim_matches('"').trim_matches('\'');
                        if clean_sub == "fake-ip-filter" {
                            has_fake_ip_filter_in_dns = true;
                        }
                    }
                }
            }
        }
        kept.push_str(line);
        kept.push('\n');
    }
    if pending_rules_guard_inject {
        push_tun_loop_guard_rules(&mut kept, "  ");
    }
    if in_dns_block && !has_fake_ip_filter_in_dns {
        push_default_fake_ip_filter(&mut kept, dns_child_indent.as_deref().unwrap_or("  "));
    }

    let bind_addr = if app_cfg.allow_lan { "*" } else { "127.0.0.1" };
    kept.push_str("\n# Android runtime security & network overrides\n");
    kept.push_str("external-controller: \"\"\n");
    if let Some(sec) = ipc_secret.map(str::trim).filter(|s| !s.is_empty()) {
        kept.push_str(&format!("secret: \"{sec}\"\n"));
    }
    kept.push_str(&format!("mixed-port: {}\n", app_cfg.mixed_port));
    kept.push_str(&format!("allow-lan: {}\n", app_cfg.allow_lan));
    kept.push_str(&format!("bind-address: \"{bind_addr}\"\n"));
    kept.push_str(&format!("ipv6: {}\n", app_cfg.ipv6));
    kept.push_str(&format!("mode: {}\n", mihomo_cfg.mode.as_api_str()));
    let tolerant_level = match mihomo_cfg.log_level.trim().to_ascii_lowercase().as_str() {
        "debug" => "debug",
        "warn" | "warning" => "warning",
        "err" | "error" => "error",
        "silent" => "silent",
        _ => "info",
    };
    kept.push_str(&format!("log-level: {tolerant_level}\n"));
    kept.push_str("profile:\n  store-selected: true\n  store-fake-ip: true\n");
    kept.push_str("geo-auto-update: false\n");
    kept.push_str("geodata-mode: false\n");
    kept.push_str("geodata-loader: memconservative\n");
    kept.push_str("find-process-mode: strict\n");
    if !kept
        .lines()
        .any(|l| top_level_yaml_key(l) == Some("geox-url"))
    {
        kept.push_str(
            "geox-url:\n  geoip: \"https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat\"\n  geosite: \"https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat\"\n  mmdb: \"https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb\"\n  asn: \"https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb\"\n",
        );
    }
    kept.push_str(
        "tun:\n  enable: false\n  auto-route: false\n  auto-detect-interface: false\n  stack: gvisor\n  dns-hijack:\n    - any:53\n",
    );
    if !has_dns_block {
        kept.push_str(&format!(
            "dns:\n  enable: true\n  ipv6: {}\n  enhanced-mode: fake-ip\n  fake-ip-range: 198.18.0.1/16\n",
            app_cfg.ipv6
        ));
        push_default_fake_ip_filter(&mut kept, "  ");
        kept.push_str(
            "  default-nameserver:\n    - 223.5.5.5\n    - 119.29.29.29\n    - 1.1.1.1\n  nameserver:\n    - https://doh.pub/dns-query\n    - https://dns.alidns.com/dns-query\n    - https://1.1.1.1/dns-query\n",
        );
    }
    if !has_rules_block {
        kept.push_str("rules:\n");
        push_tun_loop_guard_rules(&mut kept, "  ");
        kept.push_str("  - MATCH,DIRECT\n");
    }
    kept
}

fn load_base_profile_raw(data_dir: &Path, profile_cfg: &ProfileConfig) -> Result<Option<String>> {
    let Some(raw_id) = profile_cfg
        .current
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let current_id = dirs::validate_safe_id(raw_id)?;
    let path = dirs::profile_file_path(data_dir, current_id);
    if !path.exists() {
        if current_id == "default" {
            return Ok(None);
        }
        anyhow::bail!("active profile file does not exist: {}", path.display());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read active profile {}", path.display()))?;
    Ok(Some(raw))
}

fn compile_raw_to_android_yaml(
    raw: &str,
    label: &str,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    ipc_secret: Option<&str>,
) -> Result<String> {
    match parse_profile_yaml(raw, label) {
        Ok(doc) => synthesize_android_runtime_doc(doc, app_cfg, mihomo_cfg, ipc_secret),
        Err(_err) if looks_like_clash_yaml(raw) => Ok(synthesize_tolerant_android_runtime_yaml(
            raw, app_cfg, mihomo_cfg, ipc_secret,
        )),
        Err(err) => Err(err),
    }
}

/// Compiles the active profile + app settings into an Android-safe `<data_dir>/work/config.yaml`.
pub fn compile_runtime_config(
    data_dir: &Path,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    profile_cfg: &ProfileConfig,
    ipc_secret: Option<&str>,
) -> Result<PathBuf> {
    let yaml_out = match load_base_profile_raw(data_dir, profile_cfg)? {
        Some(raw) => {
            compile_raw_to_android_yaml(&raw, "active-profile", app_cfg, mihomo_cfg, ipc_secret)?
        }
        None => synthesize_android_runtime_doc(
            build_skeleton_profile(),
            app_cfg,
            mihomo_cfg,
            ipc_secret,
        )?,
    };
    let out_path = dirs::work_config_path(data_dir);
    dirs::atomic_write_str(&out_path, &yaml_out)?;
    Ok(out_path)
}

/// Validates and synthesizes an unpersisted candidate YAML profile into `staged_out_path`
/// before committing changes to `profiles/{id}.yaml` or activating the profile.
pub fn compile_staged_profile_candidate(
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    candidate_id: &str,
    candidate_yaml: &str,
    ipc_secret: Option<&str>,
    staged_out_path: &Path,
) -> Result<()> {
    let safe_id = dirs::validate_safe_id(candidate_id)?;
    let yaml_out =
        compile_raw_to_android_yaml(candidate_yaml, safe_id, app_cfg, mihomo_cfg, ipc_secret)?;
    dirs::atomic_write_str(staged_out_path, &yaml_out)?;
    Ok(())
}

/// Extracts ordered proxy group names from a profile YAML (useful to preserve YAML order on live sync).
pub fn extract_ordered_group_names(raw_yaml: &str) -> Vec<String> {
    let Ok(Value::Mapping(root)) = parse_profile_yaml(raw_yaml, "preview") else {
        return Vec::new();
    };
    let Some(Value::Sequence(groups)) = root.get("proxy-groups") else {
        return Vec::new();
    };
    groups
        .iter()
        .filter_map(|g| g.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// Parses proxy groups and routing rules directly from profile YAML so the user immediately sees
/// imported groups, nodes, and rules before tapping Connect.
pub fn extract_preview_from_yaml(raw_yaml: &str) -> Result<(Vec<ProxyGroupView>, Vec<RuleView>)> {
    let doc = parse_profile_yaml(raw_yaml, "preview")?;
    let Some(root) = doc.as_mapping() else {
        return Ok((Vec::new(), Vec::new()));
    };

    let mut proxy_meta: HashMap<String, (String, bool)> = HashMap::new();
    if let Some(Value::Sequence(proxies)) = root.get("proxies") {
        for p in proxies {
            if let Some(m) = p.as_mapping() {
                if let Some(name) = m.get("name").and_then(Value::as_str) {
                    let ptype = m
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("Proxy")
                        .to_string();
                    let udp = m.get("udp").and_then(Value::as_bool).unwrap_or(false);
                    proxy_meta.insert(name.to_string(), (ptype, udp));
                }
            }
        }
    }

    let mut group_names: HashSet<String> = HashSet::new();
    if let Some(Value::Sequence(raw_groups)) = root.get("proxy-groups") {
        for g in raw_groups {
            if let Some(name) = g.get("name").and_then(Value::as_str) {
                group_names.insert(name.to_string());
            }
        }
    }

    let mut groups = Vec::new();
    if let Some(Value::Sequence(raw_groups)) = root.get("proxy-groups") {
        for g in raw_groups {
            let Some(m) = g.as_mapping() else {
                continue;
            };
            let Some(name) = m.get("name").and_then(Value::as_str) else {
                continue;
            };
            let group_type = m
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("select")
                .to_string();
            let hidden = m.get("hidden").and_then(Value::as_bool).unwrap_or(false);

            let mut all_nodes = Vec::new();
            if let Some(Value::Sequence(members)) = m.get("proxies") {
                for mem in members {
                    let Some(node_name) = mem.as_str() else {
                        continue;
                    };
                    let (ptype, udp) = if let Some((t, u)) = proxy_meta.get(node_name) {
                        (t.clone(), *u)
                    } else if node_name.eq_ignore_ascii_case("DIRECT") {
                        ("Direct".to_string(), true)
                    } else if node_name.eq_ignore_ascii_case("REJECT")
                        || node_name.eq_ignore_ascii_case("REJECT-DROP")
                    {
                        ("Reject".to_string(), false)
                    } else if group_names.contains(node_name) {
                        ("Selector".to_string(), true)
                    } else {
                        ("Proxy".to_string(), false)
                    };
                    let mut view = ProxyNodeView::new(node_name, ptype);
                    view.udp = udp;
                    all_nodes.push(view);
                }
            }
            let now = all_nodes
                .first()
                .map(|n| n.name.clone())
                .unwrap_or_default();

            groups.push(ProxyGroupView {
                name: name.to_string(),
                group_type,
                now,
                all: all_nodes,
                hidden,
                testing: false,
                tested_count: 0,
                total_test_count: 0,
            });
        }
    }

    let mut rules = Vec::new();
    if let Some(Value::Sequence(raw_rules)) = root.get("rules") {
        for item in raw_rules {
            let line = match item {
                Value::String(s) => s.trim().to_string(),
                Value::Sequence(parts) => parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
                _ => continue,
            };
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rule_view) = parse_yaml_rule_line(rules.len(), &line) {
                rules.push(rule_view);
            }
        }
    }

    Ok((groups, rules))
}

/// Counts `(unique_proxy_nodes, rules)` directly from raw YAML for profile card badges.
pub fn extract_preview_counts(raw_yaml: &str) -> (usize, usize) {
    let Ok(doc) = parse_profile_yaml(raw_yaml, "counts") else {
        return (0, 0);
    };
    let Some(root) = doc.as_mapping() else {
        return (0, 0);
    };
    let node_count = root
        .get("proxies")
        .and_then(Value::as_sequence)
        .map(Vec::len)
        .unwrap_or(0);
    let rule_count = root
        .get("rules")
        .and_then(Value::as_sequence)
        .map(Vec::len)
        .unwrap_or(0);
    (node_count, rule_count)
}

/// Extracts `proxy_name -> (server, port)` from raw profile YAML for offline TCP latency probes.
/// Supports both strict YAML and tolerant duplicate-key YAML fallback.
pub fn extract_proxy_endpoints_from_yaml(raw_yaml: &str) -> HashMap<String, (String, u16)> {
    let mut out = HashMap::new();
    if let Ok(Value::Mapping(root)) = parse_profile_yaml(raw_yaml, "endpoints") {
        if let Some(Value::Sequence(proxies)) = root.get("proxies") {
            for p in proxies {
                let Some(m) = p.as_mapping() else {
                    continue;
                };
                let Some(name) = m
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(server) = m
                    .get("server")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let port = m
                    .get("port")
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                    })
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|&p| p > 0);
                if let Some(port) = port {
                    out.insert(name.to_string(), (server.to_string(), port));
                }
            }
        }
        return out;
    }

    // Tolerant fallback when profile YAML has duplicate top-level keys accepted by Go yaml.v3.
    extract_proxy_endpoints_tolerant(raw_yaml)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn extract_proxy_endpoints_tolerant(raw_yaml: &str) -> HashMap<String, (String, u16)> {
    let mut out = HashMap::new();
    let mut in_proxies = false;
    let mut cur_name: Option<String> = None;
    let mut cur_server: Option<String> = None;
    let mut cur_port: Option<u16> = None;

    let flush = |out: &mut HashMap<String, (String, u16)>,
                 name: &mut Option<String>,
                 server: &mut Option<String>,
                 port: &mut Option<u16>| {
        if let (Some(n), Some(s), Some(p)) = (name.take(), server.take(), port.take()) {
            if !n.is_empty() && !s.is_empty() && p > 0 {
                out.insert(n, (s, p));
            }
        }
    };

    for line in raw_yaml.lines() {
        if let Some(key) = top_level_yaml_key(line) {
            if in_proxies {
                flush(&mut out, &mut cur_name, &mut cur_server, &mut cur_port);
            }
            in_proxies = key == "proxies";
            continue;
        }
        if !in_proxies {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            flush(&mut out, &mut cur_name, &mut cur_server, &mut cur_port);
            let rest = rest.trim();
            if rest.starts_with('{') && rest.ends_with('}') {
                if let Ok(Value::Mapping(m)) = serde_yaml_ng::from_str::<Value>(rest) {
                    if let (Some(n), Some(s), Some(p)) = (
                        m.get("name").and_then(Value::as_str),
                        m.get("server").and_then(Value::as_str),
                        m.get("port").and_then(|v| {
                            v.as_u64()
                                .or_else(|| v.as_str().and_then(|x| x.trim().parse::<u64>().ok()))
                        }),
                    ) {
                        if let Ok(port) = u16::try_from(p) {
                            if port > 0 {
                                out.insert(n.trim().to_string(), (s.trim().to_string(), port));
                            }
                        }
                    }
                }
                continue;
            }
            if let Some((k, v)) = rest.split_once(':') {
                let k = k.trim();
                let v = unquote_yaml_scalar(v);
                match k {
                    "name" => cur_name = Some(v),
                    "server" => cur_server = Some(v),
                    "port" => cur_port = v.parse::<u16>().ok(),
                    _ => {}
                }
            }
        } else if let Some((k, v)) = trimmed.split_once(':') {
            let k = k.trim();
            let v = unquote_yaml_scalar(v);
            match k {
                "name" => cur_name = Some(v),
                "server" => cur_server = Some(v),
                "port" => cur_port = v.parse::<u16>().ok(),
                _ => {}
            }
        }
    }
    if in_proxies {
        flush(&mut out, &mut cur_name, &mut cur_server, &mut cur_port);
    }
    out
}

fn parse_yaml_rule_line(index: usize, line: &str) -> Option<RuleView> {
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 2 || parts[0].is_empty() {
        return None;
    }
    let rule_type = parts[0].to_string();
    let upper = rule_type.to_ascii_uppercase();
    if upper == "MATCH" || upper == "FINAL" {
        return Some(RuleView {
            index,
            rule_type,
            payload: String::new(),
            proxy: parts[1].to_string(),
            disabled: false,
            hit_count: 0,
        });
    }
    if parts.len() < 3 {
        return None;
    }
    let last_is_option = parts
        .last()
        .is_some_and(|p| p.eq_ignore_ascii_case("no-resolve") || p.eq_ignore_ascii_case("src"));
    let (proxy_idx, suffix_opt) = if last_is_option && parts.len() >= 4 {
        (parts.len() - 2, Some(parts[parts.len() - 1]))
    } else {
        (parts.len() - 1, None)
    };
    let mut payload = parts[1..proxy_idx].join(",");
    if let Some(opt) = suffix_opt {
        if !payload.is_empty() {
            payload.push(',');
        }
        payload.push_str(opt);
    }
    Some(RuleView {
        index,
        rule_type,
        payload,
        proxy: parts[proxy_idx].to_string(),
        disabled: false,
        hit_count: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_runtime_synthesis_enforces_security_tun_and_dns_fallbacks() {
        let dir = std::env::temp_dir().join(format!("cm_core_factory_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dirs::ensure_data_subdirs(&dir).unwrap();

        let profile_yaml = r#"
external-controller: 0.0.0.0:9090
external-controller-tls: 0.0.0.0:9443
external-controller-unix: /tmp/untrusted.sock
external-controller-pipe: '\\.\pipe\mihomo'
external-doh-server: /dns-query
external-ui: /tmp/ui
external-ui-name: xd
external-ui-url: https://example.invalid/ui.zip
tun:
  enable: true
  auto-route: true
  auto-detect-interface: true
dns:
  enable: true
  default-nameserver:
    - system
  nameserver:
    - system
proxies:
  - name: "🇭🇰 HK 01"
    type: ss
    server: 1.2.3.4
    port: 443
    udp: true
proxy-groups:
  - name: "PROXY"
    type: select
    proxies:
      - "🇭🇰 HK 01"
      - DIRECT
rules:
  - DOMAIN-SUFFIX,google.com,PROXY
  - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
  - MATCH,PROXY
"#;
        dirs::atomic_write_str(&dirs::profile_file_path(&dir, "p1"), profile_yaml).unwrap();
        let app_cfg = AppConfig {
            mixed_port: 7895,
            allow_lan: false,
            ipv6: true,
            ..AppConfig::default()
        };
        let mihomo_cfg = ControledMihomoConfig::default();
        let profile_cfg = ProfileConfig {
            current: Some("p1".to_string()),
            items: Vec::new(),
            extra: Default::default(),
        };

        let out_path =
            compile_runtime_config(&dir, &app_cfg, &mihomo_cfg, &profile_cfg, Some("sec123"))
                .unwrap();
        let compiled_raw = fs::read_to_string(&out_path).unwrap();
        let doc: Value = serde_yaml_ng::from_str(&compiled_raw).unwrap();

        assert_eq!(doc["external-controller"], Value::String(String::new()));
        assert!(doc.get("external-controller-tls").is_none());
        assert!(doc.get("external-controller-unix").is_none());
        assert!(doc.get("external-controller-pipe").is_none());
        assert!(doc.get("external-doh-server").is_none());
        assert!(doc.get("external-ui").is_none());
        assert!(doc.get("external-ui-name").is_none());
        assert!(doc.get("external-ui-url").is_none());
        assert_eq!(doc["secret"], Value::String("sec123".to_string()));
        assert_eq!(doc["mixed-port"], Value::Number(7895.into()));
        assert_eq!(doc["bind-address"], Value::String("127.0.0.1".to_string()));
        assert_eq!(doc["ipv6"], Value::Bool(true));
        assert_eq!(doc["geo-auto-update"], Value::Bool(false));
        assert_eq!(doc["geodata-mode"], Value::Bool(false));
        assert_eq!(
            doc["geodata-loader"],
            Value::String("memconservative".to_string())
        );
        assert_eq!(
            doc["find-process-mode"],
            Value::String("strict".to_string())
        );
        assert_eq!(doc["tun"]["enable"], Value::Bool(false));
        assert_eq!(doc["tun"]["auto-route"], Value::Bool(false));
        assert_eq!(doc["tun"]["auto-detect-interface"], Value::Bool(false));

        let fake_ip_filter = doc["dns"]["fake-ip-filter"].as_sequence().unwrap();
        assert!(fake_ip_filter.iter().any(|v| v.as_str() == Some("*.lan")));
        assert!(fake_ip_filter
            .iter()
            .any(|v| v.as_str() == Some("+.msftconnecttest.com")));
        assert!(fake_ip_filter
            .iter()
            .any(|v| v.as_str() == Some("+.msftncsi.com")));

        let ns = doc["dns"]["nameserver"].as_sequence().unwrap();
        assert!(!ns.is_empty());
        assert!(ns.iter().all(|v| v.as_str() != Some("system")));
        let def_ns = doc["dns"]["default-nameserver"].as_sequence().unwrap();
        assert!(def_ns.iter().any(|v| v.as_str() == Some("223.5.5.5")));

        let compiled_rules = doc["rules"].as_sequence().unwrap();
        assert_eq!(
            compiled_rules[0].as_str(),
            Some("IP-CIDR,172.19.0.0/30,REJECT,no-resolve")
        );
        assert_eq!(
            compiled_rules[1].as_str(),
            Some("IP-CIDR6,fdfe:dcba:9876::/126,REJECT,no-resolve")
        );
        assert_eq!(
            compiled_rules[2].as_str(),
            Some("DOMAIN-SUFFIX,google.com,PROXY")
        );

        // Verify offline preview extraction
        let (groups, rules) = extract_preview_from_yaml(profile_yaml).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "PROXY");
        assert_eq!(groups[0].now, "🇭🇰 HK 01");
        assert_eq!(groups[0].all[0].region_badge.as_deref(), Some("HK"));
        assert_eq!(groups[0].all[0].display_name, "HK 01");
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[1].payload, "192.168.0.0/16,no-resolve");
        assert_eq!(rules[1].proxy, "DIRECT");
        assert_eq!(rules[2].rule_type, "MATCH");
        assert_eq!(rules[2].proxy, "PROXY");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tolerant_runtime_synthesis_handles_duplicate_keys_safely() {
        let dir =
            std::env::temp_dir().join(format!("cm_core_factory_dup_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dirs::ensure_data_subdirs(&dir).unwrap();

        let dup_yaml = r#"
external-controller: 0.0.0.0:9090
redir-port: 7892
tproxy-port: 7893
port: 7890
socks-port: 7891
tun:
  enable: true
  auto-route: true
mode: rule
mode: global
proxies:
  - name: "🇭🇰 HK 01"
    type: ss
    server: 1.2.3.4
    port: 443
    cipher: aes-128-gcm
    password: secret
proxy-groups:
  - name: Proxy
    type: select
    proxies:
      - "🇭🇰 HK 01"
rules:
  - MATCH,Proxy
"#;
        let staged = dirs::work_dir(&dir).join(".staged-dup.yaml");
        let app_cfg = AppConfig::default();
        let mihomo_cfg = ControledMihomoConfig::default();

        compile_staged_profile_candidate(
            &app_cfg,
            &mihomo_cfg,
            "dup",
            dup_yaml,
            Some("tok999"),
            &staged,
        )
        .expect("duplicate-key Clash YAML must pass tolerant compilation");

        let out = fs::read_to_string(&staged).unwrap();
        assert!(!out.contains("0.0.0.0:9090"));
        assert!(out.contains("external-controller: \"\""));
        assert!(out.contains("secret: \"tok999\""));
        assert!(out.contains("enable: false"));
        assert!(out.contains("https://doh.pub/dns-query"));
        assert!(out.contains("HK 01"));
        assert!(out.contains("cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb"));
        assert!(out.contains("geo-auto-update: false"));
        assert!(out.contains("geodata-mode: false"));
        assert!(out.contains("geodata-loader: memconservative"));
        assert!(out.contains("find-process-mode: strict"));
        assert!(out.contains("fake-ip-filter:"));
        assert!(out.contains("'*.lan'"));
        assert!(out.contains("'+.msftncsi.com'"));
        assert!(!out.contains("redir-port:"));
        assert!(!out.contains("tproxy-port:"));
        let guard_v4_pos = out
            .find("IP-CIDR,172.19.0.0/30,REJECT,no-resolve")
            .expect("tolerant synthesis must inject IPv4 TUN loop guard rule");
        let guard_v6_pos = out
            .find("IP-CIDR6,fdfe:dcba:9876::/126,REJECT,no-resolve")
            .expect("tolerant synthesis must inject IPv6 TUN loop guard rule");
        let match_pos = out
            .find("MATCH,Proxy")
            .expect("original MATCH rule preserved");
        assert!(guard_v4_pos < match_pos && guard_v6_pos < match_pos);

        let endpoints = extract_proxy_endpoints_from_yaml(dup_yaml);
        assert_eq!(
            endpoints.get("🇭🇰 HK 01"),
            Some(&("1.2.3.4".to_string(), 443))
        );

        // Verify tolerant synthesis preserves valid YAML for flow-style, anchored, and null rules
        for (label, rules_snippet, expect_match) in [
            ("inline_flow", "rules: [\"MATCH,Proxy\"]\n", true),
            ("empty_flow_comment", "rules: [ ] # empty\n", false),
            ("indented_flow", "rules:\n  [\"MATCH,Proxy\"]\n", true),
            ("null_rules", "rules: null # none\n", true),
            (
                "anchored_inline_flow",
                "rules: &r [\"MATCH,Proxy\"]\n",
                true,
            ),
            ("anchored_empty_flow", "rules: &r []\n", false),
            ("anchored_null", "rules: &r null\n", true),
            ("anchored_block", "rules: &r\n  - MATCH,Proxy\n", true),
        ] {
            let flow_yaml = format!("proxies: []\nproxy-groups: []\n{rules_snippet}");
            let rendered =
                synthesize_tolerant_android_runtime_yaml(&flow_yaml, &app_cfg, &mihomo_cfg, None);
            let parsed: Value = serde_yaml_ng::from_str(&rendered)
                .unwrap_or_else(|e| panic!("case {label} produced invalid YAML: {e}\n{rendered}"));
            let seq = parsed["rules"]
                .as_sequence()
                .unwrap_or_else(|| panic!("case {label} missing rules sequence:\n{rendered}"));
            assert_eq!(
                seq[0].as_str(),
                Some("IP-CIDR,172.19.0.0/30,REJECT,no-resolve"),
                "case {label}"
            );
            assert_eq!(
                seq[1].as_str(),
                Some("IP-CIDR6,fdfe:dcba:9876::/126,REJECT,no-resolve"),
                "case {label}"
            );
            if expect_match {
                assert!(
                    seq.len() >= 3,
                    "case {label} dropped original/fallback MATCH"
                );
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
