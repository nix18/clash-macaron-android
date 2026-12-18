use cm_types::{InstalledAppInfo, ProxyNodeView, RuleView};

/// Bilingual region alias group mapping shorthand codes/pinyin to canonical region names and codes.
struct RegionAliasGroup {
    triggers: &'static [&'static str],
    cjk_or_full_targets: &'static [&'static str],
    short_code_targets: &'static [&'static str],
}

const REGION_ALIASES: &[RegionAliasGroup] = &[
    RegionAliasGroup {
        triggers: &["hk", "xg", "xianggang", "hongkong", "hong kong", "香港"],
        cjk_or_full_targets: &["香港", "hong kong", "hongkong"],
        short_code_targets: &["hk", "hkg"],
    },
    RegionAliasGroup {
        triggers: &[
            "jp", "rb", "riben", "japan", "tokyo", "osaka", "日本", "东京", "大阪",
        ],
        cjk_or_full_targets: &["日本", "东京", "大阪", "japan", "tokyo", "osaka"],
        short_code_targets: &["jp", "jpn", "nrt", "kix"],
    },
    RegionAliasGroup {
        triggers: &["sg", "xjp", "xinjiapo", "singapore", "新加坡", "狮城"],
        cjk_or_full_targets: &["新加坡", "狮城", "singapore"],
        short_code_targets: &["sg", "sgp", "sin"],
    },
    RegionAliasGroup {
        triggers: &["tw", "taiwan", "taipei", "台湾", "台北"],
        cjk_or_full_targets: &["台湾", "台北", "taiwan", "taipei"],
        short_code_targets: &["tw", "twn", "tpe"],
    },
    RegionAliasGroup {
        triggers: &[
            "us",
            "usa",
            "mg",
            "meiguo",
            "america",
            "美国",
            "洛杉矶",
            "圣何塞",
        ],
        cjk_or_full_targets: &[
            "美国",
            "洛杉矶",
            "圣何塞",
            "西雅图",
            "united states",
            "america",
            "los angeles",
            "san jose",
            "seattle",
        ],
        short_code_targets: &["us", "usa", "lax", "sjc"],
    },
    RegionAliasGroup {
        triggers: &["kr", "hg", "hanguo", "korea", "seoul", "韩国", "首尔"],
        cjk_or_full_targets: &["韩国", "首尔", "korea", "seoul"],
        short_code_targets: &["kr", "kor", "icn"],
    },
    RegionAliasGroup {
        triggers: &["uk", "yg", "yingguo", "britain", "london", "英国", "伦敦"],
        cjk_or_full_targets: &["英国", "伦敦", "united kingdom", "britain", "london"],
        short_code_targets: &["uk", "gbr", "lhr"],
    },
    RegionAliasGroup {
        triggers: &[
            "de",
            "dg",
            "deguo",
            "germany",
            "frankfurt",
            "德国",
            "法兰克福",
        ],
        cjk_or_full_targets: &["德国", "法兰克福", "germany", "frankfurt"],
        short_code_targets: &["de", "deu", "fra"],
    },
];

fn contains_bounded_ascii_code(haystack_lower: &str, code: &str) -> bool {
    if !code.is_ascii() {
        return haystack_lower.contains(code);
    }
    let bytes = haystack_lower.as_bytes();
    let needle = code.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }

    let mut start = 0;
    while let Some(rel_idx) = haystack_lower[start..].find(code) {
        let idx = start + rel_idx;
        let end = idx + needle.len();
        let prev_is_alpha = idx > 0 && bytes[idx - 1].is_ascii_alphabetic();
        let next_is_alpha = end < bytes.len() && bytes[end].is_ascii_alphabetic();
        if !prev_is_alpha && !next_is_alpha {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn region_alias_score(token_lower: &str, candidate_lower: &str) -> Option<i32> {
    for group in REGION_ALIASES {
        if group.triggers.contains(&token_lower) {
            for target in group.cjk_or_full_targets {
                if candidate_lower.contains(target) {
                    return Some(620);
                }
            }
            for code in group.short_code_targets {
                if contains_bounded_ascii_code(candidate_lower, code) {
                    return Some(600);
                }
            }
        }
    }
    None
}

fn subsequence_score(needle: &str, haystack: &str) -> Option<i32> {
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.is_empty() {
        return Some(0);
    }

    let mut n_idx = 0usize;
    let mut score = 150i32;
    let mut prev_matched_pos: Option<usize> = None;
    let mut prev_char_was_sep = true;

    for (h_pos, h_ch) in haystack.chars().enumerate() {
        if n_idx < needle_chars.len() && h_ch == needle_chars[n_idx] {
            if h_pos == 0 || prev_char_was_sep {
                score += 35;
            }
            if let Some(prev) = prev_matched_pos {
                if h_pos == prev + 1 {
                    score += 45;
                } else {
                    let gap = (h_pos - prev - 1) as i32;
                    score -= gap.min(18) * 3;
                }
            }
            prev_matched_pos = Some(h_pos);
            n_idx += 1;
        }
        prev_char_was_sep = matches!(
            h_ch,
            ' ' | '-' | '_' | '/' | '|' | '[' | ']' | '(' | ')' | '.' | ':'
        );
    }

    if n_idx == needle_chars.len() {
        Some(score.max(40))
    } else {
        None
    }
}

fn max_score(current: Option<i32>, val: i32) -> Option<i32> {
    Some(current.map_or(val, |cur| cur.max(val)))
}

fn score_single_token(token_lower: &str, candidate_lower: &str) -> Option<i32> {
    if token_lower.is_empty() {
        return Some(0);
    }

    let mut best: Option<i32> = None;

    if candidate_lower == token_lower {
        best = max_score(best, 1200);
    } else if candidate_lower.starts_with(token_lower) {
        best = max_score(best, 950);
    } else if token_lower.len() == 2 && token_lower.is_ascii() {
        if contains_bounded_ascii_code(candidate_lower, token_lower) {
            best = max_score(best, 840);
        } else if let Some(pos) = candidate_lower.find(token_lower) {
            best = max_score(best, 420 - (pos as i32).min(80));
        }
    } else if let Some(pos) = candidate_lower.find(token_lower) {
        best = max_score(best, 780 - (pos as i32).min(120));
    }

    if let Some(alias_pts) = region_alias_score(token_lower, candidate_lower) {
        best = max_score(best, alias_pts);
    }

    if best.is_none() && (token_lower.chars().count() >= 3 || !token_lower.is_ascii()) {
        if let Some(sub_pts) = subsequence_score(token_lower, candidate_lower) {
            best = max_score(best, sub_pts);
        }
    }

    best
}

/// Computes a bilingual region-alias-aware fuzzy match score (`Some(score)` if matched).
/// Empty or whitespace-only queries return `Some(0)`.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }

    let candidate_lower = candidate.to_lowercase();
    let mut total_score = 0i32;

    for raw_token in trimmed.split_whitespace() {
        let token_lower = raw_token.to_lowercase();
        let pts = score_single_token(&token_lower, &candidate_lower)?;
        total_score += pts;
    }

    let len_penalty = (candidate.chars().count() as i32).min(80);
    Some(total_score - len_penalty)
}

pub fn fuzzy_matches(query: &str, candidate: &str) -> bool {
    fuzzy_score(query, candidate).is_some()
}

/// Filters proxy nodes matching `query` across display name, raw name, ISO badge, and type
/// while preserving the original top-to-bottom order from the profile/group.
pub fn filter_proxy_nodes<'a>(nodes: &'a [ProxyNodeView], query: &str) -> Vec<&'a ProxyNodeView> {
    if query.trim().is_empty() {
        return nodes.iter().collect();
    }
    nodes
        .iter()
        .filter(|node| {
            fuzzy_score(query, &node.display_name).is_some()
                || fuzzy_score(query, &node.name).is_some()
                || node
                    .region_badge
                    .as_deref()
                    .is_some_and(|iso| fuzzy_score(query, iso).is_some())
                || fuzzy_score(query, &node.proxy_type).is_some()
        })
        .collect()
}

/// Filters and ranks routing rules matching `query` across type, payload, and target proxy.
pub fn filter_rules<'a>(rules: &'a [RuleView], query: &str) -> Vec<&'a RuleView> {
    if query.trim().is_empty() {
        return rules.iter().collect();
    }
    let mut scored: Vec<(i32, usize, &'a RuleView)> = rules
        .iter()
        .enumerate()
        .filter_map(|(idx, rule)| {
            let combined = format!("{} {} {}", rule.rule_type, rule.payload, rule.proxy);
            fuzzy_score(query, &combined).map(|s| (s, idx, rule))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, r)| r).collect()
}

/// Filters installed Android apps for the Per-App Proxy picker, honoring `show_system` and ranking matches.
pub fn filter_installed_apps<'a>(
    apps: &'a [InstalledAppInfo],
    query: &str,
    show_system: bool,
) -> Vec<&'a InstalledAppInfo> {
    let trimmed = query.trim();
    let mut scored: Vec<(i32, &'a InstalledAppInfo)> = apps
        .iter()
        .filter(|app| show_system || !app.is_system)
        .filter_map(|app| {
            if trimmed.is_empty() {
                return Some((0, app));
            }
            let label_score = fuzzy_score(trimmed, &app.label);
            let pkg_score = fuzzy_score(trimmed, &app.package_name).map(|s| s - 40);
            let best = match (label_score, pkg_score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            best.map(|s| (s, app))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.label.to_lowercase().cmp(&b.1.label.to_lowercase()))
            .then_with(|| a.1.package_name.cmp(&b.1.package_name))
    });
    scored.into_iter().map(|(_, app)| app).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_region_aliases_and_subsequence_match_nodes() {
        let nodes = vec![
            ProxyNodeView::new("🇭🇰 香港 IEPL 01", "Shadowsocks"),
            ProxyNodeView::new("🇯🇵 Tokyo Direct", "Trojan"),
            ProxyNodeView::new("🇺🇸 Los Angeles 02", "Vless"),
            ProxyNodeView::new("🇩🇪 Frankfurt 01", "VMess"),
        ];

        let hk = filter_proxy_nodes(&nodes, "hk");
        assert_eq!(hk.len(), 1);
        assert!(hk[0].name.contains("香港"));

        let jp = filter_proxy_nodes(&nodes, "日本");
        assert_eq!(jp.len(), 1);
        assert!(jp[0].name.contains("Tokyo"));

        let de = filter_proxy_nodes(&nodes, "de");
        assert_eq!(de.len(), 1);
        assert!(de[0].name.contains("Frankfurt"));

        let sub = filter_proxy_nodes(&nodes, "la02");
        assert_eq!(sub.len(), 1);
        assert!(sub[0].name.contains("Los Angeles"));
    }

    #[test]
    fn filter_proxy_nodes_preserves_top_to_bottom_order() {
        let nodes = vec![
            ProxyNodeView::new("🇭🇰 香港 IEPL 专线 01", "Shadowsocks"),
            ProxyNodeView::new("🇯🇵 Tokyo 01", "Trojan"),
            ProxyNodeView::new("🇭🇰 香港", "Shadowsocks"),
            ProxyNodeView::new("🇭🇰 香港 02", "Vless"),
        ];

        let hits = filter_proxy_nodes(&nodes, "香港");
        let names: Vec<&str> = hits.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["🇭🇰 香港 IEPL 专线 01", "🇭🇰 香港", "🇭🇰 香港 02"]);
    }

    #[test]
    fn filter_installed_apps_hides_system_when_requested() {
        let apps = vec![
            InstalledAppInfo::from_package_and_label("org.mozilla.firefox", "Firefox", false),
            InstalledAppInfo::from_package_and_label("com.android.settings", "Settings", true),
            InstalledAppInfo::from_package_and_label("org.telegram.messenger", "Telegram", false),
        ];

        assert_eq!(filter_installed_apps(&apps, "", false).len(), 2);
        assert_eq!(filter_installed_apps(&apps, "", true).len(), 3);
        let hits = filter_installed_apps(&apps, "tele", false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].package_name, "org.telegram.messenger");
    }
}
