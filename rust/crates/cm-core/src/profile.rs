use crate::dirs;
use crate::factory::extract_preview_counts;
use crate::sub_convert::{
    convert_proxy_uris_to_clash_yaml, decode_base64_flexible, looks_like_clash_yaml,
    percent_decode_utf8,
};
use anyhow::{Context, Result};
use cm_types::{ProfileConfig, ProfileItem, SubscriptionUserInfo};
use serde_yaml_ng::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static PROFILE_ID_SALT: AtomicU64 = AtomicU64::new(0);

pub const DEFAULT_SUBSCRIPTION_UA: &str = "ClashMetaForAndroid/2.11.5 (clash.meta; mihomo)";
const FALLBACK_SUBSCRIPTION_UAS: &[&str] = &[
    "clash-verge/v2.2.3",
    "mihomo.party/v2.0.5 (clash.meta)",
    "Clash/1.18.0",
];
pub const MAX_SUBSCRIPTION_BYTES: usize = 16 * 1024 * 1024;

const HTML_INSPECT_BYTES: usize = 4 * 1024;
const HTML_HEAD_PREFIXES: &[&str] = &["<!doctype html", "<html", "<head", "<body", "<script"];
const HTML_SMUGGLED_TAGS: &[&str] = &["<html", "<head", "<body", "<script"];

fn prefix_up_to_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Detects HTML/XHTML error or challenge pages, including comment/XML-prefixed HTML smuggling
/// within the first 4 KiB.
pub fn looks_like_html(raw: &str) -> bool {
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim_start();
    if trimmed.is_empty() {
        return false;
    }
    let head = prefix_up_to_bytes(trimmed, HTML_INSPECT_BYTES).to_ascii_lowercase();
    if HTML_HEAD_PREFIXES
        .iter()
        .any(|prefix| head.starts_with(prefix))
    {
        return true;
    }
    if (head.starts_with("<!--") || head.starts_with("<?xml"))
        && (head.contains("<!doctype html") || HTML_SMUGGLED_TAGS.iter().any(|t| head.contains(t)))
    {
        return true;
    }
    false
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Generates a unique hexadecimal profile ID safe as a single filename component.
pub fn generate_profile_id() -> String {
    let salt = PROFILE_ID_SALT.fetch_add(1, Ordering::Relaxed) & 0xfff;
    let ms = now_unix_ms().saturating_add(salt);
    format!("{ms:x}")
}

/// Normalizes and validates raw subscription or local profile text into Mihomo-ready YAML.
///
/// Supports:
/// - Standard Clash/Mihomo YAML mappings (including UTF-8 BOM stripped).
/// - Base64-encoded Clash/Mihomo YAML.
/// - Base64-encoded or plain newline-separated proxy URI lists (`ss://`, `vmess://`, `vless://`,
///   `trojan://`, `hysteria2://`, `hy2://`, `tuic://`, `socks5://`).
/// - Tolerant Clash/Mihomo YAML containing Go `yaml.v3`-compatible quirks (such as duplicate
///   mapping keys) that strict YAML 1.2 parsers reject.
pub fn normalize_profile_content(raw: &str) -> Result<String> {
    if raw.len() > MAX_SUBSCRIPTION_BYTES {
        anyhow::bail!(
            "profile exceeds {} byte limit ({} bytes)",
            MAX_SUBSCRIPTION_BYTES,
            raw.len()
        );
    }
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        anyhow::bail!("profile content is empty");
    }

    if let Ok(Value::Mapping(map)) = serde_yaml_ng::from_str::<Value>(trimmed) {
        if !map.is_empty() {
            return Ok(clean.to_string());
        }
    }

    if let Some(decoded) = decode_base64_flexible(trimmed) {
        let dec_clean = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);
        let dec_trimmed = dec_clean.trim();
        if !dec_trimmed.is_empty() && !looks_like_html(dec_trimmed) {
            if let Ok(Value::Mapping(map)) = serde_yaml_ng::from_str::<Value>(dec_trimmed) {
                if !map.is_empty() {
                    return Ok(dec_clean.to_string());
                }
            }
            if let Some(converted) = convert_proxy_uris_to_clash_yaml(dec_trimmed) {
                return Ok(converted);
            }
            if looks_like_clash_yaml(dec_trimmed) {
                return Ok(dec_clean.to_string());
            }
        }
    }

    if let Some(converted) = convert_proxy_uris_to_clash_yaml(trimmed) {
        return Ok(converted);
    }

    if looks_like_clash_yaml(trimmed) {
        return Ok(clean.to_string());
    }

    if looks_like_html(trimmed) {
        anyhow::bail!("subscription response is an HTML page instead of Clash/Mihomo config");
    }

    let parsed: Value =
        serde_yaml_ng::from_str(trimmed).context("invalid YAML syntax in profile")?;
    let Some(map) = parsed.as_mapping() else {
        anyhow::bail!("profile YAML root must be a key-value mapping");
    };
    if map.is_empty() {
        anyhow::bail!("profile YAML mapping is empty");
    }
    Ok(clean.to_string())
}

/// Validates that `yaml_text` is non-empty, within [`MAX_SUBSCRIPTION_BYTES`], and represents
/// valid Clash/Mihomo YAML, Base64-encoded YAML, or a convertible proxy URI subscription.
pub fn validate_profile_yaml(yaml_text: &str) -> Result<()> {
    normalize_profile_content(yaml_text).map(|_| ())
}

#[derive(Debug, Clone)]
pub struct FetchedSubscription {
    pub yaml_content: String,
    pub sub_info: Option<SubscriptionUserInfo>,
    pub suggested_name: Option<String>,
    pub used_local_proxy: bool,
}

#[derive(Debug, Clone)]
pub struct SubscriptionFetchParams {
    pub user_agent: String,
    pub timeout_ms: u64,
    pub mixed_port: u16,
    pub auth_token: Option<String>,
    pub prefer_proxy: bool,
}

impl Default for SubscriptionFetchParams {
    fn default() -> Self {
        Self {
            user_agent: DEFAULT_SUBSCRIPTION_UA.to_string(),
            timeout_ms: 30_000,
            mixed_port: 0,
            auth_token: None,
            prefer_proxy: false,
        }
    }
}

fn parse_content_disposition_filename(header_val: &str) -> Option<String> {
    let mut candidate: Option<String> = None;
    for part in header_val.split(';') {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let val = p[10..].trim().trim_matches('"');
            let encoded = val.split_once("''").map(|(_, r)| r).unwrap_or(val);
            let decoded = percent_decode_utf8(encoded);
            if !decoded.trim().is_empty() {
                candidate = Some(decoded);
                break;
            }
        } else if lower.starts_with("filename=") && candidate.is_none() {
            let val = p[9..].trim().trim_matches('"');
            let decoded = percent_decode_utf8(val);
            if !decoded.trim().is_empty() {
                candidate = Some(decoded);
            }
        }
    }
    let raw_name = candidate?;
    let leaf = raw_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&raw_name)
        .trim();
    let stripped = leaf
        .strip_suffix(".yaml")
        .or_else(|| leaf.strip_suffix(".yml"))
        .or_else(|| leaf.strip_suffix(".YAML"))
        .or_else(|| leaf.strip_suffix(".YML"))
        .or_else(|| leaf.strip_suffix(".txt"))
        .unwrap_or(leaf)
        .trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

enum DownloadError {
    /// Server rejected or returned non-config/HTML body that may succeed with a different Clash UA.
    RetryWithFallbackUa(anyhow::Error),
    /// Transport, timeout, size cap, or server-side failure where switching UA will not help.
    Fatal(anyhow::Error),
}

async fn download_once(
    client: &reqwest::Client,
    url: &str,
    auth_token: Option<&str>,
) -> std::result::Result<(String, Option<SubscriptionUserInfo>, Option<String>), DownloadError> {
    let mut req = client.get(url);
    if let Some(token) = auth_token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(reqwest::header::AUTHORIZATION, token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("failed to request subscription URL: {url}"))
        .map_err(DownloadError::Fatal)?;

    let status = resp.status();
    if !status.is_success() {
        let err = anyhow::anyhow!("subscription server returned HTTP {status}");
        return if matches!(status.as_u16(), 400 | 403 | 406 | 415) {
            Err(DownloadError::RetryWithFallbackUa(err))
        } else {
            Err(DownloadError::Fatal(err))
        };
    }

    // Do NOT reject based on HTTP Content-Type (many Clash panels emit `text/html` for YAML/Base64).
    // Always read within MAX_SUBSCRIPTION_BYTES and inspect the actual payload instead.
    let content_length = resp.content_length().or_else(|| {
        resp.headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    if let Some(cl) = content_length {
        if cl > MAX_SUBSCRIPTION_BYTES as u64 {
            return Err(DownloadError::Fatal(anyhow::anyhow!(
                "subscription response too large ({cl} bytes exceeds {MAX_SUBSCRIPTION_BYTES} byte limit)"
            )));
        }
    }

    let sub_info = resp
        .headers()
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case("subscription-userinfo"))
        .and_then(|(_, v)| v.to_str().ok())
        .and_then(SubscriptionUserInfo::parse_header);

    let suggested_name = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename);

    let mut resp = resp;
    let initial_cap = content_length
        .map(|n| (n as usize).min(MAX_SUBSCRIPTION_BYTES))
        .unwrap_or(0);
    let mut body_bytes = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .context("failed to read subscription response body")
        .map_err(DownloadError::Fatal)?
    {
        if body_bytes.len().saturating_add(chunk.len()) > MAX_SUBSCRIPTION_BYTES {
            return Err(DownloadError::Fatal(anyhow::anyhow!(
                "subscription response exceeded {MAX_SUBSCRIPTION_BYTES} byte limit while streaming"
            )));
        }
        body_bytes.extend_from_slice(&chunk);
    }

    let text = String::from_utf8(body_bytes)
        .context("subscription response is not valid UTF-8")
        .map_err(DownloadError::RetryWithFallbackUa)?;
    let normalized =
        normalize_profile_content(&text).map_err(DownloadError::RetryWithFallbackUa)?;
    Ok((normalized, sub_info, suggested_name))
}

async fn download_with_ua_fallback<F>(
    build_client: &F,
    url: &str,
    auth_token: Option<&str>,
    primary_ua: &str,
    allow_fallback_uas: bool,
) -> Result<(String, Option<SubscriptionUserInfo>, Option<String>)>
where
    F: Fn(&str) -> Result<reqwest::Client>,
{
    let primary_client = build_client(primary_ua)?;
    let first_err = match download_once(&primary_client, url, auth_token).await {
        Ok(ok) => return Ok(ok),
        Err(DownloadError::Fatal(err)) => return Err(err),
        Err(DownloadError::RetryWithFallbackUa(err)) => err,
    };

    if !allow_fallback_uas {
        return Err(first_err);
    }

    let mut last_err = first_err;
    for fallback_ua in FALLBACK_SUBSCRIPTION_UAS {
        if fallback_ua.eq_ignore_ascii_case(primary_ua) {
            continue;
        }
        let client = build_client(fallback_ua)?;
        match download_once(&client, url, auth_token).await {
            Ok(ok) => return Ok(ok),
            Err(DownloadError::Fatal(err)) => return Err(err),
            Err(DownloadError::RetryWithFallbackUa(err)) => last_err = err,
        }
    }
    Err(last_err)
}

/// Downloads a remote Clash/Mihomo subscription via pure-Rust `reqwest` (`rustls-tls`),
/// supporting `Content-Type: text/html` responses carrying YAML/Base64/proxy-URI payloads,
/// automatic Clash User-Agent fallback, `Subscription-Userinfo`, `Content-Disposition` naming,
/// and retrying via `http://127.0.0.1:{mixed_port}` if configured.
pub async fn fetch_remote_subscription(
    url: &str,
    params: &SubscriptionFetchParams,
) -> Result<FetchedSubscription> {
    let trimmed_url = url.trim();
    let parsed_url = url::Url::parse(trimmed_url).context("invalid subscription URL")?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        anyhow::bail!("only http:// and https:// subscription URLs are supported");
    }

    let custom_ua = params.user_agent.trim();
    let (ua, allow_fallback_uas) = if custom_ua.is_empty() || custom_ua == DEFAULT_SUBSCRIPTION_UA {
        (DEFAULT_SUBSCRIPTION_UA, true)
    } else {
        (custom_ua, false)
    };
    let timeout = Duration::from_millis(params.timeout_ms.clamp(3_000, 120_000));
    let auth = params.auth_token.as_deref();

    let build_direct = |agent: &str| -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .no_proxy()
            .user_agent(agent)
            .timeout(timeout)
            .build()
            .context("failed to build direct HTTP client")
    };
    let build_proxy = |port: u16| {
        move |agent: &str| -> Result<reqwest::Client> {
            let proxy_url = format!("http://127.0.0.1:{port}");
            let proxy = reqwest::Proxy::all(&proxy_url)
                .with_context(|| format!("failed to build local fallback proxy {proxy_url}"))?;
            reqwest::Client::builder()
                .proxy(proxy)
                .user_agent(agent)
                .timeout(timeout)
                .build()
                .context("failed to build proxy HTTP client")
        }
    };

    if params.prefer_proxy && params.mixed_port > 0 {
        let proxy_builder = build_proxy(params.mixed_port);
        match download_with_ua_fallback(&proxy_builder, trimmed_url, auth, ua, allow_fallback_uas)
            .await
        {
            Ok((yaml_content, sub_info, suggested_name)) => {
                return Ok(FetchedSubscription {
                    yaml_content,
                    sub_info,
                    suggested_name,
                    used_local_proxy: true,
                });
            }
            Err(proxy_err) => {
                return match download_with_ua_fallback(
                    &build_direct,
                    trimmed_url,
                    auth,
                    ua,
                    allow_fallback_uas,
                )
                .await
                {
                    Ok((yaml_content, sub_info, suggested_name)) => Ok(FetchedSubscription {
                        yaml_content,
                        sub_info,
                        suggested_name,
                        used_local_proxy: false,
                    }),
                    Err(direct_err) => Err(anyhow::anyhow!(
                        "subscription fetch failed via proxy ({proxy_err:#}) and direct ({direct_err:#})"
                    )),
                };
            }
        }
    }

    match download_with_ua_fallback(&build_direct, trimmed_url, auth, ua, allow_fallback_uas).await
    {
        Ok((yaml_content, sub_info, suggested_name)) => Ok(FetchedSubscription {
            yaml_content,
            sub_info,
            suggested_name,
            used_local_proxy: false,
        }),
        Err(direct_err) => {
            if params.mixed_port == 0 {
                return Err(direct_err);
            }
            let proxy_builder = build_proxy(params.mixed_port);
            match download_with_ua_fallback(
                &proxy_builder,
                trimmed_url,
                auth,
                ua,
                allow_fallback_uas,
            )
            .await
            {
                Ok((yaml_content, sub_info, suggested_name)) => Ok(FetchedSubscription {
                    yaml_content,
                    sub_info,
                    suggested_name,
                    used_local_proxy: true,
                }),
                Err(proxy_err) => Err(anyhow::anyhow!(
                    "subscription fetch failed direct ({direct_err:#}) and via local proxy ({proxy_err:#})"
                )),
            }
        }
    }
}

/// Persists a fetched remote subscription to `profiles/{id}.yaml` and updates `ProfileConfig`.
pub fn persist_remote_profile(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    name: &str,
    url: &str,
    fetched: FetchedSubscription,
) -> Result<ProfileItem> {
    let id = generate_profile_id();
    let display_name = if !name.trim().is_empty() {
        name.trim().to_string()
    } else if let Some(suggested) = fetched
        .suggested_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        suggested.to_string()
    } else {
        url::Url::parse(url.trim())
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| format!("Profile {id}"))
    };

    let (node_count, rule_count) = extract_preview_counts(&fetched.yaml_content);
    let file_path = dirs::profile_file_path(data_dir, &id);
    dirs::atomic_write_str(&file_path, &fetched.yaml_content)?;

    let item = ProfileItem {
        id: id.clone(),
        name: display_name,
        profile_type: "remote".to_string(),
        url: Some(url.trim().to_string()),
        updated: Some(now_unix_ms()),
        sub_info: fetched.sub_info,
        node_count,
        rule_count,
        extra: BTreeMap::new(),
    };

    profile_cfg.items.push(item.clone());
    if profile_cfg.current.is_none() {
        profile_cfg.current = Some(id);
    }
    dirs::save_profile_config(data_dir, profile_cfg)?;
    Ok(item)
}

/// Validates, normalizes, and imports raw local YAML / Base64 / URI subscription text into
/// `profiles/{id}.yaml` and registers it in `ProfileConfig`.
pub fn import_local_yaml(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    name: &str,
    yaml_content: &str,
) -> Result<ProfileItem> {
    let normalized = normalize_profile_content(yaml_content)?;

    let id = generate_profile_id();
    let display_name = if name.trim().is_empty() {
        format!("Local {id}")
    } else {
        name.trim().to_string()
    };

    let (node_count, rule_count) = extract_preview_counts(&normalized);
    let file_path = dirs::profile_file_path(data_dir, &id);
    dirs::atomic_write_str(&file_path, &normalized)?;

    let item = ProfileItem {
        id: id.clone(),
        name: display_name,
        profile_type: "local".to_string(),
        url: None,
        updated: Some(now_unix_ms()),
        sub_info: None,
        node_count,
        rule_count,
        extra: BTreeMap::new(),
    };

    profile_cfg.items.push(item.clone());
    if profile_cfg.current.is_none() {
        profile_cfg.current = Some(id);
    }
    dirs::save_profile_config(data_dir, profile_cfg)?;
    Ok(item)
}

/// Decodes RFC 3986 `%XX` octets WITHOUT converting `+` to ASCII space, preserving Base64 tokens.
fn percent_decode_rfc3986(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' && idx + 2 < bytes.len() {
            let hi = (bytes[idx + 1] as char).to_digit(16);
            let lo = (bytes[idx + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                idx += 3;
                continue;
            }
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses RFC 3986 `clash://install-config?...` and `mihomo://install-config?...` deep links,
/// strictly rejecting `install-plugin`, unknown actions, and non-`http(s)` target URLs.
pub fn parse_deep_link_url(raw: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("clash")
        && !parsed.scheme().eq_ignore_ascii_case("mihomo")
    {
        return None;
    }

    let action_ok = match parsed.host_str() {
        Some(host) if !host.is_empty() => {
            host.eq_ignore_ascii_case("install-config")
                && parsed.path().trim_matches('/').is_empty()
        }
        _ => {
            let mut segments = parsed.path().split('/').filter(|seg| !seg.is_empty());
            matches!(segments.next(), Some(first) if first.eq_ignore_ascii_case("install-config"))
                && segments.next().is_none()
        }
    };
    if !action_ok {
        return None;
    }

    let query = parsed.query()?;
    let mut sub_url: Option<String> = None;
    let mut sub_name: Option<String> = None;

    for pair in query.split('&') {
        let Some((raw_k, raw_v)) = pair.split_once('=') else {
            continue;
        };
        let key = percent_decode_rfc3986(raw_k.trim());
        match key.as_str() {
            "url" => {
                let decoded = percent_decode_rfc3986(raw_v.trim());
                let clean = decoded.trim();
                if !clean.is_empty() {
                    sub_url = Some(clean.to_string());
                }
            }
            "name" => {
                let decoded = percent_decode_rfc3986(raw_v.trim());
                let clean = decoded.trim();
                if !clean.is_empty() {
                    sub_name = Some(clean.to_string());
                }
            }
            _ => {}
        }
    }

    let target_url = sub_url?;
    let validated = url::Url::parse(&target_url).ok()?;
    if !matches!(validated.scheme(), "http" | "https") {
        return None;
    }

    let name = sub_name.unwrap_or_else(|| {
        validated
            .host_str()
            .map(str::to_string)
            .unwrap_or_else(|| "Imported Profile".to_string())
    });
    Some((name, target_url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_link_parser_accepts_valid_config_and_rejects_plugins_or_non_http() {
        let (name, url) = parse_deep_link_url(
            "clash://install-config?url=https%3A%2F%2Fsub.example.com%2Fapi%3Ftoken%3Da+b%2B1&name=My%20Airport",
        )
        .expect("valid clash deep link");
        assert_eq!(name, "My Airport");
        assert_eq!(url, "https://sub.example.com/api?token=a+b+1");

        let (m_name, m_url) =
            parse_deep_link_url("mihomo://install-config?url=http://127.0.0.1:8080/sub.yaml")
                .expect("valid mihomo deep link");
        assert_eq!(m_name, "127.0.0.1");
        assert_eq!(m_url, "http://127.0.0.1:8080/sub.yaml");

        // Reject install-plugin
        assert!(
            parse_deep_link_url("clash://install-plugin?url=https://evil.example/plugin.js")
                .is_none()
        );
        // Reject non-http(s) URLs
        assert!(parse_deep_link_url("clash://install-config?url=file:///etc/passwd").is_none());
        assert!(parse_deep_link_url("mihomo://install-config?url=javascript:alert(1)").is_none());
    }

    #[test]
    fn validate_profile_yaml_rejects_html_smuggling_and_strips_bom() {
        assert!(validate_profile_yaml("<!DOCTYPE html><html><body>502</body></html>").is_err());
        assert!(validate_profile_yaml("<head><title>Portal</title></head>").is_err());
        assert!(validate_profile_yaml("<body>captive portal</body>").is_err());
        assert!(validate_profile_yaml("<script>location='/'</script>").is_err());
        assert!(validate_profile_yaml(
            "<!-- Cloudflare challenge -->\n<html><body>Checking browser...</body></html>"
        )
        .is_err());
        assert!(
            validate_profile_yaml("<!-- pad comment -->\n<script>window.alert(1)</script>")
                .is_err()
        );
        assert!(validate_profile_yaml(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head></html>"
        )
        .is_err());
        assert!(validate_profile_yaml("   ").is_err());
        assert!(validate_profile_yaml("\u{feff}mode: rule\nrules:\n  - MATCH,DIRECT\n").is_ok());
        assert!(
            validate_profile_yaml("# YAML comment\nmode: rule\nrules:\n  - MATCH,DIRECT\n").is_ok()
        );
    }

    #[tokio::test]
    async fn fetch_remote_subscription_enforces_size_cap_and_handles_real_world_panels() {
        use base64::Engine;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let ua = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("user-agent:"))
                        .map(|l| l[11..].trim())
                        .unwrap_or("");
                    if first_line.starts_with("GET /too-large-header ") {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/yaml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            MAX_SUBSCRIPTION_BYTES + 1024
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if first_line.starts_with("GET /too-large-chunked ") {
                        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/yaml\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                        if sock.write_all(header.as_bytes()).await.is_err() {
                            return;
                        }
                        let payload = "a".repeat(64 * 1024);
                        let chunk_frame = format!("{:x}\r\n{payload}\r\n", payload.len());
                        // Stream > 16 MiB without Content-Length; client must abort early
                        for _ in 0..270 {
                            if sock.write_all(chunk_frame.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                        let _ = sock.write_all(b"0\r\n\r\n").await;
                    } else if first_line.starts_with("GET /html-ct-yaml ") {
                        // Common PHP/V2Board/SSPanel behavior: text/html header with valid YAML body
                        let body = "mode: rule\nproxies:\n  - { name: HK-01, type: ss, server: 1.2.3.4, port: 443, cipher: aes-128-gcm, password: pwd }\nrules:\n  - MATCH,DIRECT\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Disposition: attachment; filename*=UTF-8''My%20Airport.yaml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if first_line.starts_with("GET /html-ct-b64-uris ") {
                        // Universal subscription served with text/html header and Base64 URI list body
                        let raw_uris = "ss://YWVzLTEyOC1nY206cGFzczEyMw@1.2.3.4:8388#%F0%9F%87%AD%F0%9F%87%B0%20HongKong\ntrojan://secret@example.com:443?sni=example.com#Tokyo\nhy2://pass@hy.example.com:443?sni=hy.example.com#US\n";
                        let body = base64::engine::general_purpose::STANDARD.encode(raw_uris);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if first_line.starts_with("GET /ua-fallback ") {
                        // Panel returns HTML page unless UA matches clash-verge
                        if ua.contains("clash-verge") {
                            let body = "mode: rule\nrules:\n  - MATCH,DIRECT\n";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        } else {
                            let body = "<!DOCTYPE html><html><body>Use Clash Verge</body></html>";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                    } else if first_line.starts_with("GET /dup-keys ") {
                        // Airport YAML with duplicate top-level key rejected by serde_yaml_ng
                        let body = "mode: rule\nmode: global\nproxies:\n  - name: NodeA\n    type: ss\n    server: 1.2.3.4\n    port: 443\nrules:\n  - MATCH,DIRECT\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if first_line.starts_with("GET /real-html ") {
                        let body = "<!DOCTYPE html><html><body>Login Required</body></html>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else {
                        let body = "mode: rule\nrules:\n  - MATCH,DIRECT\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/yaml\r\nSubscription-Userinfo: upload=10; download=20; total=100\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let params = SubscriptionFetchParams::default();

        let err_hdr =
            fetch_remote_subscription(&format!("http://{addr}/too-large-header"), &params)
                .await
                .unwrap_err();
        assert!(err_hdr.to_string().contains("too large"), "{err_hdr:#}");

        let err_chunked =
            fetch_remote_subscription(&format!("http://{addr}/too-large-chunked"), &params)
                .await
                .unwrap_err();
        assert!(
            err_chunked.to_string().contains("exceeded"),
            "{err_chunked:#}"
        );

        // text/html Content-Type carrying valid Clash YAML MUST succeed!
        let html_yaml = fetch_remote_subscription(&format!("http://{addr}/html-ct-yaml"), &params)
            .await
            .expect("YAML served with text/html Content-Type must succeed");
        assert_eq!(html_yaml.suggested_name.as_deref(), Some("My Airport"));
        assert!(html_yaml.yaml_content.contains("HK-01"));

        // text/html Content-Type carrying Base64 URI subscription MUST decode to valid Mihomo YAML!
        let b64_uris =
            fetch_remote_subscription(&format!("http://{addr}/html-ct-b64-uris"), &params)
                .await
                .expect("Base64 proxy URIs served with text/html must convert cleanly");
        let (node_cnt, rule_cnt) = extract_preview_counts(&b64_uris.yaml_content);
        assert_eq!(node_cnt, 3);
        assert!(rule_cnt >= 1);

        // Server returning HTML unless UA is clash-verge MUST succeed via UA fallback!
        let ua_ok = fetch_remote_subscription(&format!("http://{addr}/ua-fallback"), &params)
            .await
            .expect("UA fallback must recover when panel requires clash-verge UA");
        assert!(ua_ok.yaml_content.contains("MATCH,DIRECT"));

        // Duplicate-key YAML rejected by serde_yaml_ng MUST be accepted for Mihomo yaml.v3!
        let dup_ok = fetch_remote_subscription(&format!("http://{addr}/dup-keys"), &params)
            .await
            .expect("duplicate-key Clash YAML must succeed");
        assert!(dup_ok.yaml_content.contains("NodeA"));

        // True HTML login/error page across all UAs MUST still be rejected!
        let err_html = fetch_remote_subscription(&format!("http://{addr}/real-html"), &params)
            .await
            .unwrap_err();
        assert!(err_html.to_string().contains("HTML"), "{err_html:#}");

        let ok = fetch_remote_subscription(&format!("http://{addr}/ok"), &params)
            .await
            .expect("valid small YAML subscription succeeds");
        assert_eq!(ok.sub_info.as_ref().map(|s| s.total), Some(100));

        server.abort();
    }
}
