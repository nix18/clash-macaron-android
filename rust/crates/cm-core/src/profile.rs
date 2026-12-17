use crate::dirs;
use crate::factory::extract_preview_counts;
use anyhow::{Context, Result};
use cm_types::{ProfileConfig, ProfileItem, SubscriptionUserInfo};
use serde_yaml_ng::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static PROFILE_ID_SALT: AtomicU64 = AtomicU64::new(0);

pub const DEFAULT_SUBSCRIPTION_UA: &str = "clash-macaron/0.1.0 (clash.meta; mihomo)";
pub const MAX_SUBSCRIPTION_BYTES: usize = 4 * 1024 * 1024;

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

/// Validates that `yaml_text` is non-empty, within [`MAX_SUBSCRIPTION_BYTES`], not an HTML error
/// page, and parses into a non-empty YAML mapping.
pub fn validate_profile_yaml(yaml_text: &str) -> Result<()> {
    if yaml_text.len() > MAX_SUBSCRIPTION_BYTES {
        anyhow::bail!(
            "profile YAML exceeds {} byte limit ({} bytes)",
            MAX_SUBSCRIPTION_BYTES,
            yaml_text.len()
        );
    }
    let clean = yaml_text
        .strip_prefix('\u{feff}')
        .unwrap_or(yaml_text)
        .trim();
    if clean.is_empty() {
        anyhow::bail!("profile YAML content is empty");
    }

    if looks_like_html(clean) {
        anyhow::bail!("subscription response is an HTML page instead of Clash/Mihomo YAML");
    }

    let parsed: Value = serde_yaml_ng::from_str(clean).context("invalid YAML syntax in profile")?;
    let Some(map) = parsed.as_mapping() else {
        anyhow::bail!("profile YAML root must be a key-value mapping");
    };
    if map.is_empty() {
        anyhow::bail!("profile YAML mapping is empty");
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct FetchedSubscription {
    pub yaml_content: String,
    pub sub_info: Option<SubscriptionUserInfo>,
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

async fn download_once(
    client: &reqwest::Client,
    url: &str,
    auth_token: Option<&str>,
) -> Result<(String, Option<SubscriptionUserInfo>)> {
    let mut req = client.get(url);
    if let Some(token) = auth_token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(reqwest::header::AUTHORIZATION, token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("failed to request subscription URL: {url}"))?;

    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("subscription server returned HTTP {status}");
    }

    if let Some(content_type) = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if mime == "text/html" || mime == "application/xhtml+xml" {
            anyhow::bail!(
                "subscription server returned HTML content-type '{mime}' instead of Clash/Mihomo YAML"
            );
        }
    }

    let content_length = resp.content_length().or_else(|| {
        resp.headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    if let Some(cl) = content_length {
        if cl > MAX_SUBSCRIPTION_BYTES as u64 {
            anyhow::bail!(
                "subscription response too large ({cl} bytes exceeds {MAX_SUBSCRIPTION_BYTES} byte limit)"
            );
        }
    }

    let sub_info = resp
        .headers()
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case("subscription-userinfo"))
        .and_then(|(_, v)| v.to_str().ok())
        .and_then(SubscriptionUserInfo::parse_header);

    let mut resp = resp;
    let initial_cap = content_length
        .map(|n| (n as usize).min(MAX_SUBSCRIPTION_BYTES))
        .unwrap_or(0);
    let mut body_bytes = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .context("failed to read subscription response body")?
    {
        if body_bytes.len().saturating_add(chunk.len()) > MAX_SUBSCRIPTION_BYTES {
            anyhow::bail!(
                "subscription response exceeded {MAX_SUBSCRIPTION_BYTES} byte limit while streaming"
            );
        }
        body_bytes.extend_from_slice(&chunk);
    }

    let text = String::from_utf8(body_bytes).context("subscription response is not valid UTF-8")?;
    let clean_text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
    validate_profile_yaml(&clean_text)?;
    Ok((clean_text, sub_info))
}

/// Downloads a remote Clash/Mihomo YAML subscription via pure-Rust `reqwest` (`rustls-tls`),
/// stripping UTF-8 BOM, rejecting HTML responses, parsing `Subscription-Userinfo`, and retrying
/// via `http://127.0.0.1:{mixed_port}` if configured.
pub async fn fetch_remote_subscription(
    url: &str,
    params: &SubscriptionFetchParams,
) -> Result<FetchedSubscription> {
    let trimmed_url = url.trim();
    let parsed_url = url::Url::parse(trimmed_url).context("invalid subscription URL")?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        anyhow::bail!("only http:// and https:// subscription URLs are supported");
    }

    let ua = if params.user_agent.trim().is_empty() {
        DEFAULT_SUBSCRIPTION_UA
    } else {
        params.user_agent.trim()
    };
    let timeout = Duration::from_millis(params.timeout_ms.clamp(3_000, 120_000));
    let auth = params.auth_token.as_deref();

    let build_direct = || -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .no_proxy()
            .user_agent(ua)
            .timeout(timeout)
            .build()
            .context("failed to build direct HTTP client")
    };
    let build_proxy = |port: u16| -> Result<reqwest::Client> {
        let proxy_url = format!("http://127.0.0.1:{port}");
        let proxy = reqwest::Proxy::all(&proxy_url)
            .with_context(|| format!("failed to build local fallback proxy {proxy_url}"))?;
        reqwest::Client::builder()
            .proxy(proxy)
            .user_agent(ua)
            .timeout(timeout)
            .build()
            .context("failed to build proxy HTTP client")
    };

    if params.prefer_proxy && params.mixed_port > 0 {
        let proxy_client = build_proxy(params.mixed_port)?;
        match download_once(&proxy_client, trimmed_url, auth).await {
            Ok((yaml_content, sub_info)) => {
                return Ok(FetchedSubscription {
                    yaml_content,
                    sub_info,
                    used_local_proxy: true,
                });
            }
            Err(proxy_err) => {
                let direct_client = build_direct()?;
                return match download_once(&direct_client, trimmed_url, auth).await {
                    Ok((yaml_content, sub_info)) => Ok(FetchedSubscription {
                        yaml_content,
                        sub_info,
                        used_local_proxy: false,
                    }),
                    Err(direct_err) => Err(anyhow::anyhow!(
                        "subscription fetch failed via proxy ({proxy_err:#}) and direct ({direct_err:#})"
                    )),
                };
            }
        }
    }

    let direct_client = build_direct()?;
    match download_once(&direct_client, trimmed_url, auth).await {
        Ok((yaml_content, sub_info)) => Ok(FetchedSubscription {
            yaml_content,
            sub_info,
            used_local_proxy: false,
        }),
        Err(direct_err) => {
            if params.mixed_port == 0 {
                return Err(direct_err);
            }
            let proxy_client = build_proxy(params.mixed_port)?;
            match download_once(&proxy_client, trimmed_url, auth).await {
                Ok((yaml_content, sub_info)) => Ok(FetchedSubscription {
                    yaml_content,
                    sub_info,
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
    let display_name = if name.trim().is_empty() {
        url::Url::parse(url.trim())
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| format!("Profile {id}"))
    } else {
        name.trim().to_string()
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

/// Validates and imports raw local YAML text into `profiles/{id}.yaml` and registers it in `ProfileConfig`.
pub fn import_local_yaml(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    name: &str,
    yaml_content: &str,
) -> Result<ProfileItem> {
    let clean = yaml_content
        .strip_prefix('\u{feff}')
        .unwrap_or(yaml_content);
    validate_profile_yaml(clean)?;

    let id = generate_profile_id();
    let display_name = if name.trim().is_empty() {
        format!("Local {id}")
    } else {
        name.trim().to_string()
    };

    let (node_count, rule_count) = extract_preview_counts(clean);
    let file_path = dirs::profile_file_path(data_dir, &id);
    dirs::atomic_write_str(&file_path, clean)?;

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
    async fn fetch_remote_subscription_enforces_size_cap_and_content_type() {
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
                    let mut buf = vec![0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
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
                        // Stream > 4 MiB without Content-Length; client must abort early
                        for _ in 0..80 {
                            if sock.write_all(chunk_frame.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                        let _ = sock.write_all(b"0\r\n\r\n").await;
                    } else if first_line.starts_with("GET /html-ct ") {
                        let body = "mode: rule\nrules:\n  - MATCH,DIRECT\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if first_line.starts_with("GET /xhtml-ct ") {
                        let body = "mode: rule\nrules:\n  - MATCH,DIRECT\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/xhtml+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

        let err_html = fetch_remote_subscription(&format!("http://{addr}/html-ct"), &params)
            .await
            .unwrap_err();
        assert!(err_html.to_string().contains("text/html"), "{err_html:#}");

        let err_xhtml = fetch_remote_subscription(&format!("http://{addr}/xhtml-ct"), &params)
            .await
            .unwrap_err();
        assert!(
            err_xhtml.to_string().contains("application/xhtml+xml"),
            "{err_xhtml:#}"
        );

        let ok = fetch_remote_subscription(&format!("http://{addr}/ok"), &params)
            .await
            .expect("valid small YAML subscription succeeds");
        assert_eq!(ok.sub_info.as_ref().map(|s| s.total), Some(100));

        server.abort();
    }
}
