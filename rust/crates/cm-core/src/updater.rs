//! In-app GitHub Releases updater with ABI matching and strict SHA-256 verification.

use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub const APP_CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/nix18/clash-macaron-android/releases/latest";
pub const MAX_APK_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024; // 200 MiB safety cap
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 12 * 3600; // 12 hours default

/// Returns `true` when two version strings represent the same release version.
pub fn is_same_version(a: &str, b: &str) -> bool {
    let ta = a.trim();
    let tb = b.trim();
    if ta.is_empty() || tb.is_empty() {
        return false;
    }
    match (parse_semver_triplet(ta), parse_semver_triplet(tb)) {
        (Some(va), Some(vb)) => va == vb,
        _ => ta
            .trim_start_matches(['v', 'V'])
            .eq_ignore_ascii_case(tb.trim_start_matches(['v', 'V'])),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub is_newer: bool,
    pub release_notes: String,
    pub asset_name: String,
    pub download_url: String,
    pub sha256_url: Option<String>,
    pub asset_size_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Parses a `vX.Y.Z` / `X.Y.Z` (ignoring optional `-prerelease` / `+build` suffix) into `(major, minor, patch)`.
pub fn parse_semver_triplet(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed).trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` when `candidate` is strictly newer than `current` under semantic version comparison.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (
        parse_semver_triplet(current),
        parse_semver_triplet(candidate),
    ) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Normalizes an Android ABI string (`arm64-v8a` / `x86_64`) with compile-time target arch fallback.
pub fn detect_target_abi(override_abi: Option<&str>) -> &'static str {
    if let Some(raw) = override_abi {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.contains("arm64") || lower.contains("aarch64") {
            return "arm64-v8a";
        }
        if lower.contains("x86_64") || lower.contains("amd64") {
            return "x86_64";
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        "arm64-v8a"
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        "x86_64"
    }
}

/// Extracts the expected 64-char lowercase hex SHA-256 digest for `asset_name` from a `SHA256SUMS.txt` file.
pub fn parse_sha256sums_for_asset(text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim();
    if target.is_empty() {
        return None;
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let file = parts
            .next()
            .map(|f| f.trim_start_matches('*'))
            .unwrap_or("");
        let matches_name = file == target
            || file
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|base| base == target);
        if matches_name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn build_http_client(mixed_port: u16, timeout: Duration) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(15))
        .user_agent(format!("ClashMacaronAndroid/{APP_CURRENT_VERSION}"));
    if mixed_port > 0 {
        let proxy_url = format!("http://127.0.0.1:{mixed_port}");
        if let Ok(proxy) = reqwest::Proxy::all(&proxy_url) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build().context("build updater HTTP client")
}

async fn send_with_proxy_fallback(
    url: &str,
    accept: &str,
    mixed_port: u16,
    timeout: Duration,
) -> Result<reqwest::Response> {
    if mixed_port > 0 {
        if let Ok(client) = build_http_client(mixed_port, timeout) {
            if let Ok(resp) = client.get(url).header("Accept", accept).send().await {
                if resp.status().is_success() {
                    return Ok(resp);
                }
            }
        }
    }
    let direct = build_http_client(0, timeout)?;
    let resp = direct
        .get(url)
        .header("Accept", accept)
        .send()
        .await
        .with_context(|| format!("request failed: {url}"))?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {} from {url}", resp.status());
    }
    Ok(resp)
}

/// Checks GitHub Releases `latest` endpoint and locates the matching ABI APK + `SHA256SUMS.txt`.
pub async fn check_latest_release(
    api_url: &str,
    current_version: &str,
    abi: &str,
    mixed_port: u16,
) -> Result<ReleaseUpdateInfo> {
    let resp = send_with_proxy_fallback(
        api_url,
        "application/vnd.github+json",
        mixed_port,
        Duration::from_secs(20),
    )
    .await?;

    let release: GitHubRelease = resp
        .json()
        .await
        .context("decode GitHub latest release JSON")?;
    let latest_version = release.tag_name.trim().to_string();
    let is_newer = is_newer_version(current_version, &latest_version);

    let abi_lower = abi.to_ascii_lowercase();
    let apk_asset = release
        .assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".apk") && lower.contains(&abi_lower)
        })
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".apk"))
        });

    let sha_asset = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"));

    let (asset_name, download_url, asset_size_bytes) = match apk_asset {
        Some(a) => (a.name.clone(), a.browser_download_url.clone(), a.size),
        None => {
            if is_newer {
                anyhow::bail!("release {latest_version} has no APK asset for ABI '{abi}'");
            }
            (String::new(), String::new(), 0)
        }
    };

    let release_notes = release
        .body
        .unwrap_or_default()
        .lines()
        .take(12)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    Ok(ReleaseUpdateInfo {
        current_version: current_version.trim().trim_start_matches('v').to_string(),
        latest_version,
        is_newer,
        release_notes,
        asset_name,
        download_url,
        sha256_url: sha_asset.map(|a| a.browser_download_url.clone()),
        asset_size_bytes,
    })
}

/// Downloads an APK via streaming while computing SHA-256 on the fly, verifies against `SHA256SUMS.txt`
/// when provided, and atomically moves the verified file into `dest_path`.
pub async fn download_and_verify_apk<F>(
    download_url: &str,
    sha256_url: Option<&str>,
    asset_name: &str,
    expected_size: u64,
    dest_path: &Path,
    mixed_port: u16,
    mut on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(u8),
{
    if download_url.trim().is_empty() {
        anyhow::bail!("empty update APK download URL");
    }

    // Fetch expected SHA-256 first so missing/tampered checksum files fail fast before downloading MBs.
    let expected_sha256 = if let Some(url) = sha256_url.filter(|u| !u.trim().is_empty()) {
        let resp = send_with_proxy_fallback(url, "text/plain", mixed_port, Duration::from_secs(20))
            .await
            .context("fetch SHA256SUMS.txt")?;
        let text = resp.text().await.context("read SHA256SUMS.txt body")?;
        let digest = parse_sha256sums_for_asset(&text, asset_name)
            .ok_or_else(|| anyhow!("asset '{asset_name}' missing from SHA256SUMS.txt"))?;
        Some(digest)
    } else {
        None
    };

    let parent = dest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("create update directory {}", parent.display()))?;

    let tmp_path = parent.join(format!(
        ".{}.part",
        dest_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("update.apk")
    ));
    let _ = fs::remove_file(&tmp_path);

    let resp = send_with_proxy_fallback(
        download_url,
        "application/octet-stream",
        mixed_port,
        Duration::from_secs(300),
    )
    .await
    .context("download update APK")?;

    let total_bytes = resp
        .content_length()
        .filter(|&n| n > 0)
        .or_else(|| (expected_size > 0).then_some(expected_size));
    if let Some(total) = total_bytes {
        if total > MAX_APK_DOWNLOAD_BYTES {
            anyhow::bail!("update APK size ({total} bytes) exceeds 200 MiB safety limit");
        }
    }

    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .with_context(|| format!("create temp APK {}", tmp_path.display()))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;
    on_progress(0);

    let mut stream = resp.bytes_stream();
    let download_res: Result<()> = async {
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.context("read APK download chunk")?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_APK_DOWNLOAD_BYTES {
                anyhow::bail!("update APK exceeded 200 MiB safety limit during download");
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .context("write APK download chunk")?;

            if let Some(total) = total_bytes {
                let pct = ((downloaded.saturating_mul(100)) / total.max(1)).min(99) as u8;
                if pct >= last_pct.saturating_add(2) {
                    last_pct = pct;
                    on_progress(pct);
                }
            }
        }
        file.flush().await.context("flush temp APK")?;
        file.sync_all().await.context("fsync temp APK")?;
        Ok(())
    }
    .await;

    drop(file);

    if let Err(err) = download_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if downloaded == 0 {
        let _ = fs::remove_file(&tmp_path);
        anyhow::bail!("downloaded APK is empty");
    }

    let actual_hex = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    if let Some(expected) = expected_sha256 {
        if actual_hex != expected {
            let _ = fs::remove_file(&tmp_path);
            anyhow::bail!(
                "SHA-256 verification failed for {asset_name} (expected {expected}, got {actual_hex})"
            );
        }
    }

    fs::rename(&tmp_path, dest_path).with_context(|| {
        format!(
            "move verified APK {} -> {}",
            tmp_path.display(),
            dest_path.display()
        )
    })?;
    on_progress(100);
    Ok(dest_path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn semver_comparison_handles_v_prefix_and_ordering() {
        assert!(is_newer_version("0.1.2", "v0.1.3"));
        assert!(is_newer_version("v0.1.2", "0.2.0"));
        assert!(is_newer_version("0.1.9", "v0.1.10"));
        assert!(!is_newer_version("0.1.3", "v0.1.3"));
        assert!(!is_newer_version("0.1.3", "v0.1.2"));
        assert!(!is_newer_version("0.1.3", "not-a-version"));
    }

    #[test]
    fn sha256sums_parser_matches_exact_asset_and_strips_star_or_path() {
        let valid_hash = "242e729eae2b943dc8548f2017f02fc5046dc8a9185367317f3f906e279005dd";
        let body = format!(
            "# release sums\n\
             0000000000000000000000000000000000000000000000000000000000000000  other.apk\n\
             {}  *dist/clash-macaron-android-v0.1.4-arm64-v8a.apk\n",
            valid_hash.to_ascii_uppercase()
        );
        assert_eq!(
            parse_sha256sums_for_asset(&body, "clash-macaron-android-v0.1.4-arm64-v8a.apk")
                .as_deref(),
            Some(valid_hash)
        );
        assert!(parse_sha256sums_for_asset(&body, "missing.apk").is_none());
    }

    async fn spawn_mock_release_server(
        apk_bytes: Vec<u8>,
        tamper_sha: bool,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let base_clone = base.clone();

        let digest_hex = {
            let mut h = Sha256::new();
            h.update(&apk_bytes);
            let mut hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if tamper_sha {
                hex = "f".repeat(64);
            }
            hex
        };

        let handle = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let (ctype, body): (&str, Vec<u8>) = match path {
                    "/releases/latest" => {
                        let json = serde_json::json!({
                            "tag_name": "v0.9.0",
                            "body": "Test release notes",
                            "assets": [
                                {
                                    "name": "clash-macaron-android-v0.9.0-arm64-v8a.apk",
                                    "browser_download_url": format!("{base_clone}/dl/arm64.apk"),
                                    "size": apk_bytes.len()
                                },
                                {
                                    "name": "SHA256SUMS.txt",
                                    "browser_download_url": format!("{base_clone}/dl/SHA256SUMS.txt"),
                                    "size": 128
                                }
                            ]
                        });
                        ("application/json", json.to_string().into_bytes())
                    }
                    "/dl/SHA256SUMS.txt" => (
                        "text/plain",
                        format!("{digest_hex}  clash-macaron-android-v0.9.0-arm64-v8a.apk\n")
                            .into_bytes(),
                    ),
                    "/dl/arm64.apk" => ("application/octet-stream", apk_bytes.clone()),
                    _ => ("text/plain", b"not found".to_vec()),
                };

                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(header.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            }
        });

        (base, handle)
    }

    #[tokio::test]
    async fn check_download_and_sha256_verification_pass_and_reject_tamper() {
        let apk_payload = b"PK\x03\x04fake-android-apk-bytes-1234567890".to_vec();
        let (base, server_ok) = spawn_mock_release_server(apk_payload.clone(), false).await;

        let info =
            check_latest_release(&format!("{base}/releases/latest"), "0.1.3", "arm64-v8a", 0)
                .await
                .expect("check latest release");
        assert!(info.is_newer);
        assert_eq!(info.latest_version, "v0.9.0");
        assert_eq!(
            info.asset_name,
            "clash-macaron-android-v0.9.0-arm64-v8a.apk"
        );

        let dest = std::env::temp_dir().join(format!("cm_updater_test_{}.apk", std::process::id()));
        let _ = fs::remove_file(&dest);
        let mut saw_100 = false;
        let saved = download_and_verify_apk(
            &info.download_url,
            info.sha256_url.as_deref(),
            &info.asset_name,
            info.asset_size_bytes,
            &dest,
            0,
            |pct| {
                if pct == 100 {
                    saw_100 = true;
                }
            },
        )
        .await
        .expect("verified download succeeds");
        assert!(saw_100);
        assert_eq!(fs::read(&saved).unwrap(), apk_payload);
        let _ = fs::remove_file(&saved);
        server_ok.abort();

        // Tampered SHA-256 must be rejected and must not leave a file behind.
        let (bad_base, server_bad) = spawn_mock_release_server(apk_payload, true).await;
        let bad_info = check_latest_release(
            &format!("{bad_base}/releases/latest"),
            "0.1.3",
            "arm64-v8a",
            0,
        )
        .await
        .unwrap();
        let bad_dest =
            std::env::temp_dir().join(format!("cm_updater_bad_{}.apk", std::process::id()));
        let _ = fs::remove_file(&bad_dest);
        let err = download_and_verify_apk(
            &bad_info.download_url,
            bad_info.sha256_url.as_deref(),
            &bad_info.asset_name,
            bad_info.asset_size_bytes,
            &bad_dest,
            0,
            |_| {},
        )
        .await
        .expect_err("tampered SHA-256 must fail");
        assert!(err.to_string().contains("SHA-256 verification failed"));
        assert!(!bad_dest.exists());
        server_bad.abort();
    }
}
