use crate::geoip::{self, MmdbReader};
pub use crate::nfa::domain_regex_matches;
use cm_types::{OutboundMode, ProxyGroupView, RouteHop, RoutePreviewResult, RuleView};
use std::collections::HashSet;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

/// Pure-Rust IPv4/IPv6 CIDR containment test (`"192.168.0.0/16"`, `"1.1.1.1/32,no-resolve"`).
pub fn ip_cidr_contains(cidr_payload: &str, candidate: IpAddr) -> bool {
    let cidr_token = cidr_payload.split(',').next().unwrap_or("").trim();
    if cidr_token.is_empty() {
        return false;
    }

    let (net_ip, prefix_opt): (IpAddr, Option<u8>) = match cidr_token.split_once('/') {
        Some((ip_part, prefix_part)) => {
            let Ok(ip) = ip_part.trim().parse::<IpAddr>() else {
                return false;
            };
            let Ok(p) = prefix_part.trim().parse::<u8>() else {
                return false;
            };
            (ip, Some(p))
        }
        None => {
            let Ok(ip) = cidr_token.parse::<IpAddr>() else {
                return false;
            };
            (ip, None)
        }
    };

    match net_ip {
        IpAddr::V4(net_v4) => {
            let prefix = prefix_opt.unwrap_or(32);
            if prefix > 32 {
                return false;
            }
            let cand_v4 = match candidate {
                IpAddr::V4(v4) => v4,
                IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                    Some(mapped) => mapped,
                    None => return false,
                },
            };
            let mask = if prefix == 0 {
                0u32
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(net_v4) & mask) == (u32::from(cand_v4) & mask)
        }
        IpAddr::V6(net_v6) => {
            let prefix = prefix_opt.unwrap_or(128);
            if prefix > 128 {
                return false;
            }
            let IpAddr::V6(cand_v6) = candidate else {
                return false;
            };
            let mask = if prefix == 0 {
                0u128
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(net_v6) & mask) == (u128::from(cand_v6) & mask)
        }
    }
}

pub fn domain_suffix_matches(domain: &str, suffix_payload: &str) -> bool {
    let clean_dom = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let clean_suf = suffix_payload
        .trim()
        .trim_start_matches("+.")
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean_dom.is_empty() || clean_suf.is_empty() {
        return false;
    }
    clean_dom == clean_suf
        || (clean_dom.len() > clean_suf.len()
            && clean_dom.ends_with(&clean_suf)
            && clean_dom.as_bytes()[clean_dom.len() - clean_suf.len() - 1] == b'.')
}

fn port_rule_matches(payload: &str, dst_port: u16) -> bool {
    if dst_port == 0 {
        return false;
    }
    for token in payload.split([',', '/']) {
        let trimmed = token.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("no-resolve") {
            continue;
        }
        if let Some((start_s, end_s)) = trimmed.split_once('-') {
            if let (Ok(a), Ok(b)) = (start_s.trim().parse::<u16>(), end_s.trim().parse::<u16>()) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                if (lo..=hi).contains(&dst_port) {
                    return true;
                }
            }
        } else if trimmed.parse::<u16>() == Ok(dst_port) {
            return true;
        }
    }
    false
}

fn process_name_matches(query_proc: &str, rule_payload: &str) -> bool {
    let q = query_proc.trim();
    let r = rule_payload.trim();
    if q.is_empty() || r.is_empty() {
        return false;
    }
    let q_base = q.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(q);
    let r_base = r.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(r);
    q_base.eq_ignore_ascii_case(r_base)
}

/// Normalizes a user-provided host/IP/URL target into `(clean_host_or_ip, effective_port)`.
pub fn normalize_target(raw_target: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        let host = parsed.host_str()?.trim_matches(['[', ']']).to_string();
        if host.is_empty() {
            return None;
        }
        let port = parsed
            .port()
            .or_else(|| {
                if default_port > 0 {
                    Some(default_port)
                } else {
                    parsed.port_or_known_default()
                }
            })
            .unwrap_or(443);
        return Some((host, port));
    }

    let unbracketed = trimmed.trim_matches(['[', ']']);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return Some((ip.to_string(), default_port));
    }

    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((v6_str, port_part)) = rest.split_once("]:") {
            if let (Ok(ip), Ok(p)) = (v6_str.parse::<IpAddr>(), port_part.parse::<u16>()) {
                return Some((ip.to_string(), p));
            }
        }
    } else if let Some((host_part, port_part)) = trimmed.rsplit_once(':') {
        if !host_part.contains(':') && !host_part.trim().is_empty() {
            if let Ok(p) = port_part.trim().parse::<u16>() {
                return Some((host_part.trim().to_string(), p));
            }
        }
    }

    Some((unbracketed.to_string(), default_port))
}

pub fn normalize_rule_type(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-' && *c != '_')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn wildcard_pattern_matches(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let n = t.len();
    let m = p.len();
    let mut dp = vec![false; n + 1];
    dp[0] = true;

    for i in 0..m {
        let mut next = vec![false; n + 1];
        match p[i] {
            b'*' => {
                let standalone_label =
                    (i == 0 || p[i - 1] == b'.') && (i + 1 == m || p[i + 1] == b'.');
                if standalone_label {
                    for j in 0..n {
                        if t[j] != b'.' {
                            next[j + 1] = dp[j] || next[j];
                        }
                    }
                } else {
                    next[0] = dp[0];
                    for j in 0..n {
                        next[j + 1] = dp[j + 1] || (t[j] != b'.' && next[j]);
                    }
                }
            }
            b'+' => {
                for j in 0..n {
                    next[j + 1] = dp[j] || next[j];
                }
            }
            b'?' => {
                for j in 0..n {
                    if dp[j] && t[j] != b'.' {
                        next[j + 1] = true;
                    }
                }
            }
            lit => {
                for j in 0..n {
                    if dp[j] && t[j] == lit {
                        next[j + 1] = true;
                    }
                }
            }
        }
        dp = next;
    }

    dp[n]
}

pub fn domain_wildcard_matches(domain: &str, pattern: &str) -> bool {
    let dom = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let pat = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    if dom.is_empty() || pat.is_empty() {
        return false;
    }
    if let Some(rest) = pat.strip_prefix("+.") {
        if rest.is_empty() {
            return false;
        }
        if wildcard_pattern_matches(&dom, rest) {
            return true;
        }
        return dom.bytes().enumerate().any(|(idx, b)| {
            b == b'.'
                && idx > 0
                && idx + 1 < dom.len()
                && wildcard_pattern_matches(&dom[idx + 1..], rest)
        });
    }
    if let Some(rest) = pat.strip_prefix('.') {
        if rest.is_empty() {
            return false;
        }
        return dom.bytes().enumerate().any(|(idx, b)| {
            b == b'.'
                && idx > 0
                && idx + 1 < dom.len()
                && wildcard_pattern_matches(&dom[idx + 1..], rest)
        });
    }
    wildcard_pattern_matches(&dom, &pat)
}

/// Optional GeoIP/process context for deterministic route preview evaluation.
#[derive(Debug, Clone, Default)]
pub struct RoutePreviewContext {
    pub data_dir: Option<PathBuf>,
    pub mmdb: Option<Arc<MmdbReader>>,
    pub process_name: String,
    pub resolved_ips: Vec<IpAddr>,
}

impl RoutePreviewContext {
    fn ip_matches_geoip(&self, ip: IpAddr, code: &str) -> bool {
        let upper = code.trim().to_ascii_uppercase();
        if upper.is_empty() {
            return false;
        }
        if (upper == "LAN" || upper == "PRIVATE") && geoip::is_lan_or_private_ip(ip) {
            return true;
        }
        if let Some(ref reader) = self.mmdb {
            return reader.lookup_country_codes(ip).iter().any(|c| c == &upper);
        }
        if let Some(ref dir) = self.data_dir {
            return geoip::lookup_ip_matches_geoip_code(dir, ip, &upper);
        }
        false
    }
}

/// Cycle-safe 16-hop outbound chain resolver mapping group selections to annotated [`RouteHop`]s.
pub fn resolve_outbound_chain(
    start_proxy: &str,
    groups: &[ProxyGroupView],
) -> (Vec<RouteHop>, String) {
    let mut hops = Vec::new();
    let mut visited = HashSet::new();
    let mut current = start_proxy.trim().to_string();
    if current.is_empty() {
        current = "DIRECT".to_string();
    }

    for _ in 0..16 {
        let (hop_type, delay_ms, next_hop) = if let Some(g) =
            groups.iter().find(|g| g.name == current)
        {
            let next = g.now.trim();
            let next_opt = (!next.is_empty() && next != current).then(|| next.to_string());
            (g.group_type.clone(), None, next_opt)
        } else if current.eq_ignore_ascii_case("DIRECT") || current.eq_ignore_ascii_case("REJECT") {
            ("BuiltIn".to_string(), None, None)
        } else {
            let found = groups
                .iter()
                .flat_map(|g| g.all.iter())
                .find(|n| n.name == current);
            match found {
                Some(n) => (n.proxy_type.clone(), n.delay_ms, None),
                None => ("Proxy".to_string(), None, None),
            }
        };

        hops.push(RouteHop {
            name: current.clone(),
            hop_type,
            delay_ms,
        });

        if !visited.insert(current.clone()) {
            break;
        }
        match next_hop {
            Some(next) => current = next,
            None => break,
        }
    }

    let final_exit = hops
        .last()
        .map(|h| h.name.clone())
        .unwrap_or_else(|| "DIRECT".to_string());
    (hops, final_exit)
}

fn split_payload_no_resolve(payload: &str) -> (&str, bool) {
    let trimmed = payload.trim();
    let Some((first, rest)) = trimmed.split_once(',') else {
        return (trimmed, false);
    };
    let no_resolve = rest
        .split(',')
        .any(|opt| opt.trim().eq_ignore_ascii_case("no-resolve"));
    (first.trim(), no_resolve)
}

/// Evaluates which routing rule and outbound chain handles `(target, port, network)`.
pub fn evaluate_route_preview(
    raw_target: &str,
    default_port: u16,
    network: &str,
    outbound_mode: OutboundMode,
    rules: &[RuleView],
    groups: &[ProxyGroupView],
    ctx: &RoutePreviewContext,
) -> RoutePreviewResult {
    let (clean_target, effective_port) = normalize_target(raw_target, default_port)
        .unwrap_or_else(|| (raw_target.trim().to_string(), default_port));
    let effective_network = if network.trim().is_empty() {
        "tcp".to_string()
    } else {
        network.trim().to_ascii_lowercase()
    };

    match outbound_mode {
        OutboundMode::Direct => {
            return RoutePreviewResult {
                query_target: clean_target,
                dst_port: effective_port,
                network: effective_network,
                outbound_mode,
                matched_rule_index: None,
                matched_rule_type: "DIRECT".to_string(),
                matched_rule_payload: String::new(),
                hops: vec![RouteHop {
                    name: "DIRECT".to_string(),
                    hop_type: "BuiltIn".to_string(),
                    delay_ms: None,
                }],
                final_exit: "DIRECT".to_string(),
            };
        }
        OutboundMode::Global => {
            let (hops, final_exit) = resolve_outbound_chain("GLOBAL", groups);
            return RoutePreviewResult {
                query_target: clean_target,
                dst_port: effective_port,
                network: effective_network,
                outbound_mode,
                matched_rule_index: None,
                matched_rule_type: "GLOBAL".to_string(),
                matched_rule_payload: String::new(),
                hops,
                final_exit,
            };
        }
        OutboundMode::Rule => {}
    }

    let literal_ip = clean_target.parse::<IpAddr>().ok();
    let domain_opt = literal_ip.is_none().then_some(clean_target.as_str());
    let domain_lower = domain_opt.map(|d| d.trim().trim_end_matches('.').to_ascii_lowercase());
    let mut ips = ctx.resolved_ips.clone();
    if let Some(ip) = literal_ip {
        if !ips.contains(&ip) {
            ips.insert(0, ip);
        }
    }
    let mut resolved_so_far = literal_ip.is_some();

    for rule in rules {
        if rule.disabled {
            continue;
        }
        let rtype = normalize_rule_type(&rule.rule_type);
        let payload = rule.payload.trim();
        let matched = match rtype.as_str() {
            "DOMAIN" => domain_opt.is_some_and(|d| {
                d.trim_end_matches('.')
                    .eq_ignore_ascii_case(payload.trim_end_matches('.'))
            }),
            "DOMAINSUFFIX" => domain_opt.is_some_and(|d| domain_suffix_matches(d, payload)),
            "DOMAINKEYWORD" => domain_lower.as_deref().is_some_and(|d| {
                let kw = payload.to_ascii_lowercase();
                !kw.is_empty() && d.contains(&kw)
            }),
            "DOMAINWILDCARD" => domain_opt.is_some_and(|d| domain_wildcard_matches(d, payload)),
            "DOMAINREGEX" => domain_opt.is_some_and(|d| domain_regex_matches(d, payload)),
            "IPCIDR" | "IPCIDR6" => {
                let (cidr, no_resolve) = split_payload_no_resolve(payload);
                if no_resolve && !resolved_so_far {
                    false
                } else {
                    if !no_resolve {
                        resolved_so_far = true;
                    }
                    ips.iter().any(|&ip| ip_cidr_contains(cidr, ip))
                }
            }
            "GEOIP" => {
                let (code, no_resolve) = split_payload_no_resolve(payload);
                if no_resolve && !resolved_so_far {
                    false
                } else {
                    if !no_resolve {
                        resolved_so_far = true;
                    }
                    !code.is_empty() && ips.iter().any(|&ip| ctx.ip_matches_geoip(ip, code))
                }
            }
            "PROCESSNAME" => process_name_matches(&ctx.process_name, payload),
            "DSTPORT" => port_rule_matches(payload, effective_port),
            "NETWORK" => effective_network.eq_ignore_ascii_case(payload),
            "MATCH" | "FINAL" => true,
            _ => false,
        };

        if matched {
            let (hops, final_exit) = resolve_outbound_chain(&rule.proxy, groups);
            return RoutePreviewResult {
                query_target: clean_target,
                dst_port: effective_port,
                network: effective_network,
                outbound_mode,
                matched_rule_index: Some(rule.index),
                matched_rule_type: rule.rule_type.clone(),
                matched_rule_payload: rule.payload.clone(),
                hops,
                final_exit,
            };
        }
    }

    RoutePreviewResult {
        query_target: clean_target,
        dst_port: effective_port,
        network: effective_network,
        outbound_mode,
        matched_rule_index: None,
        matched_rule_type: "UNMATCHED".to_string(),
        matched_rule_payload: String::new(),
        hops: vec![RouteHop {
            name: "DIRECT".to_string(),
            hop_type: "BuiltIn".to_string(),
            delay_ms: None,
        }],
        final_exit: "DIRECT".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cm_types::ProxyNodeView;

    #[test]
    fn route_preview_matches_domain_regex_cidr_geoip_and_resolves_cycles_safely() {
        let groups = vec![
            ProxyGroupView {
                name: "PROXY".to_string(),
                group_type: "Selector".to_string(),
                now: "Auto-HK".to_string(),
                all: vec![ProxyNodeView::new("Auto-HK", "URLTest")],
                ..Default::default()
            },
            ProxyGroupView {
                name: "Auto-HK".to_string(),
                group_type: "URLTest".to_string(),
                now: "🇭🇰 HK 01".to_string(),
                all: vec![ProxyNodeView {
                    delay_ms: Some(42),
                    ..ProxyNodeView::new("🇭🇰 HK 01", "Shadowsocks")
                }],
                ..Default::default()
            },
            ProxyGroupView {
                name: "LOOP_A".to_string(),
                group_type: "Selector".to_string(),
                now: "LOOP_B".to_string(),
                ..Default::default()
            },
            ProxyGroupView {
                name: "LOOP_B".to_string(),
                group_type: "Selector".to_string(),
                now: "LOOP_A".to_string(),
                ..Default::default()
            },
        ];

        let rules = vec![
            RuleView {
                index: 0,
                rule_type: "DOMAIN-WILDCARD".to_string(),
                payload: "*.video.example.com".to_string(),
                proxy: "PROXY".to_string(),
                disabled: false,
                hit_count: 0,
            },
            RuleView {
                index: 1,
                rule_type: "DOMAIN-REGEX".to_string(),
                payload: r"^api-\d+\.macaron\.dev$".to_string(),
                proxy: "PROXY".to_string(),
                disabled: false,
                hit_count: 0,
            },
            RuleView {
                index: 2,
                rule_type: "GEOIP".to_string(),
                payload: "LAN".to_string(),
                proxy: "DIRECT".to_string(),
                disabled: false,
                hit_count: 0,
            },
            RuleView {
                index: 3,
                rule_type: "MATCH".to_string(),
                payload: String::new(),
                proxy: "DIRECT".to_string(),
                disabled: false,
                hit_count: 0,
            },
        ];

        let ctx = RoutePreviewContext::default();
        let res = evaluate_route_preview(
            "https://api-42.macaron.dev:8443/v1",
            443,
            "tcp",
            OutboundMode::Rule,
            &rules,
            &groups,
            &ctx,
        );
        assert_eq!(res.matched_rule_index, Some(1));
        assert_eq!(res.dst_port, 8443);
        assert_eq!(res.final_exit, "🇭🇰 HK 01");
        assert_eq!(res.hops.len(), 3);
        assert_eq!(res.hops[2].delay_ms, Some(42));

        let lan = evaluate_route_preview(
            "192.168.1.50",
            80,
            "tcp",
            OutboundMode::Rule,
            &rules,
            &groups,
            &ctx,
        );
        assert_eq!(lan.matched_rule_index, Some(2));
        assert_eq!(lan.final_exit, "DIRECT");

        let (cycle_hops, _) = resolve_outbound_chain("LOOP_A", &groups);
        assert!(cycle_hops.len() <= 3);

        assert!(!domain_regex_matches(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaab",
            "(a+)+$"
        ));
    }
}
