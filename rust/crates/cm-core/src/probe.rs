use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

#[cfg(unix)]
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};

#[cfg(unix)]
static ICMP_SEQ: AtomicU16 = AtomicU16::new(1);
#[cfg(unix)]
static ICMP_TOKEN: AtomicU32 = AtomicU32::new(1);
#[cfg(unix)]
const ICMP_MAGIC: [u8; 4] = *b"CMPG";

/// Validates and normalizes a user-supplied True URL latency test target.
/// Trims surrounding whitespace and requires an `http://` or `https://` URL with a non-empty host
/// and no internal whitespace or control characters.
pub fn normalize_delay_test_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Delay test URL cannot be empty");
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Delay test URL cannot contain whitespace or control characters");
    }
    let Some((_, after_scheme)) = trimmed.split_once("://") else {
        return Err("Delay test URL must use http:// or https://");
    };
    if after_scheme.is_empty() || after_scheme.starts_with(['/', '\\']) {
        return Err("Delay test URL must include a valid host");
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "Invalid delay test URL")?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return Err("Delay test URL must use http:// or https://"),
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Delay test URL must include a valid host");
    }
    Ok(trimmed.to_string())
}

/// Parses `"host:port"` or `"[ipv6]:port"` into `(host, port)`, rejecting empty hosts or port `0`.
pub fn parse_host_port(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = rest[..close].trim();
        let after = rest[close + 1..].strip_prefix(':')?;
        (host, after.trim())
    } else {
        let (host, port_str) = trimmed.rsplit_once(':')?;
        // Reject unbracketed IPv6 literals or stray brackets.
        if host.contains(':') || host.contains('[') || host.contains(']') {
            return None;
        }
        (host.trim(), port_str.trim())
    };

    if host.is_empty() {
        return None;
    }
    let port = port_str.parse::<u16>().ok().filter(|&p| p > 0)?;
    Some((host.to_string(), port))
}

/// Computes the standard RFC 1071 one's-complement Internet checksum.
pub fn icmp_checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    let (chunks, remainder) = data.as_chunks::<2>();
    for &[hi, lo] in chunks {
        sum += u32::from(u16::from_be_bytes([hi, lo]));
    }
    if let Some(&last) = remainder.first() {
        sum += u32::from(last) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Builds a 16-byte ICMPv4 (RFC 792, type 8) or ICMPv6 (RFC 4443, type 128) Echo Request
/// carrying `seq` and an 8-byte unique magic/token payload.
pub fn build_icmp_echo_request(is_ipv6: bool, seq: u16, payload: [u8; 8]) -> [u8; 16] {
    let mut pkt = [0u8; 16];
    pkt[0] = if is_ipv6 { 128 } else { 8 };
    pkt[1] = 0;
    pkt[6..8].copy_from_slice(&seq.to_be_bytes());
    pkt[8..16].copy_from_slice(&payload);
    if !is_ipv6 {
        let csum = icmp_checksum(&pkt);
        pkt[2..4].copy_from_slice(&csum.to_be_bytes());
    }
    pkt
}

/// Validates an ICMPv4 (type 0) or ICMPv6 (type 129) Echo Reply against `expected_seq` and
/// `expected_payload`. Ignores the ICMP identifier field because Linux/Android unprivileged
/// `SOCK_DGRAM` `IPPROTO_ICMP` sockets rewrite it to the bound socket port, and tolerates an
/// outer IPv4 header on BSD/macOS.
pub fn parse_icmp_echo_reply(
    buf: &[u8],
    is_ipv6: bool,
    expected_seq: u16,
    expected_payload: &[u8; 8],
) -> bool {
    let icmp = if !is_ipv6 && buf.len() >= 20 && (buf[0] >> 4) == 4 && buf[9] == 1 {
        let ihl = usize::from(buf[0] & 0x0F) * 4;
        if ihl < 20 || buf.len() < ihl {
            return false;
        }
        &buf[ihl..]
    } else {
        buf
    };

    if icmp.len() < 16 {
        return false;
    }
    let expected_type = if is_ipv6 { 129 } else { 0 };
    if icmp[0] != expected_type || icmp[1] != 0 {
        return false;
    }
    let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
    seq == expected_seq && &icmp[8..16] == expected_payload
}

fn parse_ms_after_delimiter(tail: &str) -> Option<u32> {
    let trimmed = tail.trim_start();
    let mut end = 0usize;
    let mut seen_dot = false;
    for (idx, b) in trimmed.bytes().enumerate() {
        if b.is_ascii_digit() {
            end = idx + 1;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
            end = idx + 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let num_str = &trimmed[..end];
    let rest = trimmed[end..].trim_start();
    if rest.len() < 2 || !rest[..2].eq_ignore_ascii_case("ms") {
        return None;
    }
    let val = num_str.parse::<f64>().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some((val.round() as u32).max(1))
}

fn parse_ping_line_marker(line: &str) -> Option<u32> {
    let lower = line.to_ascii_lowercase();
    for marker in ["time=", "time<", "时间=", "时间<", "時間=", "時間<"] {
        if let Some(pos) = lower.find(marker) {
            if let Some(ms) = parse_ms_after_delimiter(&line[pos + marker.len()..]) {
                return Some(ms);
            }
        }
    }
    // Generic fallback for other locales on reply lines containing TTL.
    if lower.contains("ttl=") {
        for (idx, ch) in line.char_indices() {
            if ch == '=' || ch == '<' {
                if let Some(ms) = parse_ms_after_delimiter(&line[idx + ch.len_utf8()..]) {
                    return Some(ms);
                }
            }
        }
    }
    None
}

/// Parses RTT in milliseconds (`>= 1`) from `ping` CLI output on Linux, Android, macOS, or Windows.
pub fn parse_ping_cli_rtt_ms(output: &str) -> Option<u32> {
    output.lines().find_map(parse_ping_line_marker)
}

fn strip_ipv6_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .map(str::trim)
        .unwrap_or(trimmed)
}

async fn resolve_host_addrs(
    host: &str,
    port: u16,
    prefer_ipv6: bool,
    budget: Duration,
) -> Option<Vec<SocketAddr>> {
    let clean = strip_ipv6_brackets(host);
    if clean.is_empty() || budget.is_zero() {
        return None;
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return Some(vec![SocketAddr::new(ip, port)]);
    }
    let iter = tokio::time::timeout(budget, tokio::net::lookup_host((clean, port)))
        .await
        .ok()?
        .ok()?;
    let mut addrs: Vec<SocketAddr> = iter.collect();
    if addrs.is_empty() {
        return None;
    }
    if !prefer_ipv6 {
        addrs.sort_by_key(SocketAddr::is_ipv6);
    }
    Some(addrs)
}

/// Measures TCP handshake RTT in milliseconds (`>= 1`), resolving DNS inside `timeout_ms`
/// and preferring IPv4 addresses when `!prefer_ipv6`.
pub async fn probe_tcp_delay_ms(
    host: &str,
    port: u16,
    timeout_ms: u32,
    prefer_ipv6: bool,
) -> Option<u32> {
    if port == 0 {
        return None;
    }
    let total_budget = Duration::from_millis(u64::from(timeout_ms.clamp(500, 15_000)));
    let deadline = Instant::now() + total_budget;
    let addrs = resolve_host_addrs(host, port, prefer_ipv6, total_budget).await?;

    // Try the primary address first; if it fails fast before the deadline, try at most one
    // alternate address family if present.
    let mut candidates = Vec::with_capacity(2);
    if let Some(&first) = addrs.first() {
        candidates.push(first);
        if let Some(&alt) = addrs.iter().find(|a| a.is_ipv6() != first.is_ipv6()) {
            candidates.push(alt);
        }
    }

    for addr in candidates {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return None;
        }
        let connect_started = Instant::now();
        match tokio::time::timeout(rem, TcpStream::connect(addr)).await {
            Ok(Ok(_stream)) => return Some((connect_started.elapsed().as_millis() as u32).max(1)),
            Ok(Err(_)) => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(unix)]
enum DgramProbeOutcome {
    Measured(u32),
    Failed,
    Unsupported,
}

#[cfg(unix)]
fn is_icmp_dgram_unsupported(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(
            err.raw_os_error(),
            Some(
                libc::EACCES
                    | libc::EPERM
                    | libc::EPROTONOSUPPORT
                    | libc::EAFNOSUPPORT
                    | libc::EPROTOTYPE
            )
        )
}

#[cfg(unix)]
fn next_icmp_payload() -> [u8; 8] {
    let token = ICMP_TOKEN.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    [
        ICMP_MAGIC[0],
        ICMP_MAGIC[1],
        ICMP_MAGIC[2],
        ICMP_MAGIC[3],
        token[0],
        token[1],
        token[2],
        token[3],
    ]
}

#[cfg(unix)]
async fn probe_icmp_dgram_unix(ip: IpAddr, timeout: Duration) -> DgramProbeOutcome {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::mem::MaybeUninit;
    use tokio::io::unix::AsyncFd;

    let (domain, protocol, is_ipv6) = match ip {
        IpAddr::V4(_) => (Domain::IPV4, Protocol::ICMPV4, false),
        IpAddr::V6(_) => (Domain::IPV6, Protocol::ICMPV6, true),
    };

    let socket = match Socket::new(domain, Type::DGRAM, Some(protocol)) {
        Ok(s) => s,
        Err(err) => {
            return if is_icmp_dgram_unsupported(&err) {
                DgramProbeOutcome::Unsupported
            } else {
                DgramProbeOutcome::Failed
            };
        }
    };
    if socket.set_nonblocking(true).is_err() {
        return DgramProbeOutcome::Failed;
    }

    // SAFETY: `socket2::Socket` exclusively owns a valid non-blocking file descriptor and we
    // never close or replace its raw fd while it is owned by `AsyncFd`.
    let async_fd = match unsafe { AsyncFd::register(socket) } {
        Ok(fd) => fd,
        Err(_) => return DgramProbeOutcome::Failed,
    };

    let seq = ICMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let payload = next_icmp_payload();
    let pkt = build_icmp_echo_request(is_ipv6, seq, payload);
    let dest = SockAddr::from(SocketAddr::new(ip, 0));
    let deadline = Instant::now() + timeout;

    let sent_at = loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return DgramProbeOutcome::Failed;
        }
        let Ok(Ok(mut guard)) = tokio::time::timeout(rem, async_fd.writable()).await else {
            return DgramProbeOutcome::Failed;
        };
        let attempt_at = Instant::now();
        match guard.try_io(|inner| inner.get_ref().send_to(&pkt, &dest)) {
            Ok(Ok(_)) => break attempt_at,
            Ok(Err(err)) => {
                return if is_icmp_dgram_unsupported(&err) {
                    DgramProbeOutcome::Unsupported
                } else {
                    DgramProbeOutcome::Failed
                };
            }
            Err(_would_block) => continue,
        }
    };

    let mut raw_buf = [MaybeUninit::new(0u8); 128];
    let mut bytes = [0u8; 128];
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return DgramProbeOutcome::Failed;
        }
        let Ok(Ok(mut guard)) = tokio::time::timeout(rem, async_fd.readable()).await else {
            return DgramProbeOutcome::Failed;
        };
        match guard.try_io(|inner| inner.get_ref().recv(&mut raw_buf)) {
            Ok(Ok(n)) => {
                let count = n.min(bytes.len());
                for (dst, src) in bytes[..count].iter_mut().zip(&raw_buf[..count]) {
                    // SAFETY: `raw_buf` was initialized with `MaybeUninit::new(0u8)`
                    // and `recv` only writes valid initialized bytes into `raw_buf[..n]`.
                    *dst = unsafe { src.assume_init() };
                }
                if parse_icmp_echo_reply(&bytes[..count], is_ipv6, seq, &payload) {
                    return DgramProbeOutcome::Measured(
                        (sent_at.elapsed().as_millis() as u32).max(1),
                    );
                }
            }
            Ok(Err(_)) => return DgramProbeOutcome::Failed,
            Err(_would_block) => continue,
        }
    }
}

#[cfg(unix)]
async fn probe_icmp_cli_unix(ip: IpAddr, timeout: Duration) -> Option<u32> {
    let wait_secs = timeout.as_secs().max(1).to_string();
    let ip_str = ip.to_string();
    let is_ipv6 = ip.is_ipv6();
    let join = tokio::task::spawn_blocking(move || {
        let candidates: &[(&str, &[&str])] = if is_ipv6 {
            &[
                ("/system/bin/ping6", &["-c", "1", "-W"]),
                ("/system/bin/ping", &["-6", "-c", "1", "-W"]),
                ("ping", &["-6", "-c", "1", "-W"]),
                ("ping6", &["-c", "1", "-W"]),
            ]
        } else {
            &[
                ("/system/bin/ping", &["-c", "1", "-W"]),
                ("ping", &["-c", "1", "-W"]),
            ]
        };

        for (bin, base_args) in candidates {
            let output = std::process::Command::new(bin)
                .args(*base_args)
                .arg(&wait_secs)
                .arg(&ip_str)
                .output();
            match output {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(ms) = parse_ping_cli_rtt_ms(&stdout) {
                        return Some(ms);
                    }
                    // Binary existed and ran cleanly; no need to retry other binaries.
                    if out.status.code().is_some() {
                        return None;
                    }
                }
                Err(_) => continue,
            }
        }
        None
    });

    tokio::time::timeout(timeout + Duration::from_millis(500), join)
        .await
        .ok()?
        .ok()?
}

#[cfg(not(unix))]
async fn probe_icmp_cli_non_unix(ip: IpAddr, timeout: Duration) -> Option<u32> {
    let wait_ms = timeout.as_millis().clamp(200, 15_000).to_string();
    let ip_str = ip.to_string();
    let family_flag = if ip.is_ipv6() { "-6" } else { "-4" };
    let join = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new("ping");
        cmd.args([family_flag, "-n", "1", "-w", &wait_ms, &ip_str]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.output().ok()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_ping_cli_rtt_ms(&stdout)
    });

    tokio::time::timeout(timeout + Duration::from_millis(500), join)
        .await
        .ok()?
        .ok()?
}

/// Measures ICMP Echo RTT in milliseconds (`>= 1`).
/// Uses non-blocking unprivileged `SOCK_DGRAM` + `IPPROTO_ICMP`/`IPPROTO_ICMPV6` via Tokio
/// `AsyncFd` on Unix/Android (with automatic fallback to `ping` CLI when restricted), and
/// falls back to `ping` CLI on Windows.
pub async fn probe_icmp_delay_ms(host: &str, timeout_ms: u32, prefer_ipv6: bool) -> Option<u32> {
    let total_budget = Duration::from_millis(u64::from(timeout_ms.clamp(500, 15_000)));
    let deadline = Instant::now() + total_budget;
    let addrs = resolve_host_addrs(host, 0, prefer_ipv6, total_budget).await?;

    // Try primary resolved IP first, plus first IP of the alternate address family if dual-stack
    // (mirrors `probe_tcp_delay_ms` so unreachable IPv6/IPv4 falls back cleanly).
    let mut candidates = Vec::with_capacity(2);
    if let Some(first) = addrs.first() {
        candidates.push(first.ip());
        if let Some(alt) = addrs
            .iter()
            .find(|a| a.is_ipv4() != first.is_ipv4())
            .map(SocketAddr::ip)
        {
            candidates.push(alt);
        }
    }

    for ip in candidates {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return None;
        }

        #[cfg(unix)]
        let measured = match probe_icmp_dgram_unix(ip, rem).await {
            DgramProbeOutcome::Measured(ms) => Some(ms),
            DgramProbeOutcome::Failed => None,
            DgramProbeOutcome::Unsupported => {
                let cli_rem = deadline.saturating_duration_since(Instant::now());
                if cli_rem.is_zero() {
                    None
                } else {
                    probe_icmp_cli_unix(ip, cli_rem).await
                }
            }
        };

        #[cfg(not(unix))]
        let measured = probe_icmp_cli_non_unix(ip, rem).await;

        if measured.is_some() {
            return measured;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn normalize_delay_test_url_validates_schemes_hosts_and_whitespace() {
        assert_eq!(
            normalize_delay_test_url("https://www.gstatic.com/generate_204"),
            Ok("https://www.gstatic.com/generate_204".to_string())
        );
        assert_eq!(
            normalize_delay_test_url("  https://cp.cloudflare.com/generate_204  "),
            Ok("https://cp.cloudflare.com/generate_204".to_string())
        );
        assert_eq!(
            normalize_delay_test_url("http://captive.apple.com/hotspot-detect.html"),
            Ok("http://captive.apple.com/hotspot-detect.html".to_string())
        );
        assert_eq!(
            normalize_delay_test_url("https://example.com:8443/ping?check=1"),
            Ok("https://example.com:8443/ping?check=1".to_string())
        );

        assert!(normalize_delay_test_url("").is_err());
        assert!(normalize_delay_test_url("   \t\n  ").is_err());
        assert!(normalize_delay_test_url("https://example.com/has space").is_err());
        assert!(normalize_delay_test_url("https://example.com/\t204").is_err());
        assert!(normalize_delay_test_url("https://example.com/\n204").is_err());
        assert!(normalize_delay_test_url("ftp://example.com/generate_204").is_err());
        assert!(normalize_delay_test_url("javascript:alert(1)").is_err());
        assert!(normalize_delay_test_url("https://").is_err());
        assert!(normalize_delay_test_url("http:///generate_204").is_err());
        assert!(normalize_delay_test_url("www.gstatic.com/generate_204").is_err());
    }

    #[test]
    fn parse_host_port_handles_ipv4_domain_and_ipv6() {
        assert_eq!(
            parse_host_port("1.2.3.4:443"),
            Some(("1.2.3.4".to_string(), 443))
        );
        assert_eq!(
            parse_host_port("  node.example.com:8443  "),
            Some(("node.example.com".to_string(), 8443))
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]:443"),
            Some(("2001:db8::1".to_string(), 443))
        );
        assert_eq!(
            parse_host_port("[::1]:8080"),
            Some(("::1".to_string(), 8080))
        );
        assert_eq!(parse_host_port(""), None);
        assert_eq!(parse_host_port("example.com:0"), None);
        assert_eq!(parse_host_port("2001:db8::1:443"), None);
        assert_eq!(parse_host_port(":443"), None);
        assert_eq!(parse_host_port("[]:443"), None);
    }

    #[test]
    fn icmp_checksum_matches_rfc1071_and_self_verifies() {
        // RFC 1071 example sequence
        let sample = [0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
        assert_eq!(icmp_checksum(&sample), 0x220d);

        // Odd-length buffer handling
        let odd = [0x08, 0x00, 0x01];
        assert_eq!(icmp_checksum(&odd), !(0x0800u16.wrapping_add(0x0100)));

        // Built ICMPv4 request must checksum to 0 over the whole packet
        let payload = *b"CMPG1234";
        let req4 = build_icmp_echo_request(false, 42, payload);
        assert_eq!(req4[0], 8);
        assert_eq!(req4[1], 0);
        assert_eq!(u16::from_be_bytes([req4[6], req4[7]]), 42);
        assert_eq!(&req4[8..16], &payload);
        assert_eq!(icmp_checksum(&req4), 0);

        // Built ICMPv6 request has type 128 and zero checksum (kernel fills pseudo-header checksum)
        let req6 = build_icmp_echo_request(true, 7, payload);
        assert_eq!(req6[0], 128);
        assert_eq!(req6[1], 0);
        assert_eq!(&req6[2..4], &[0, 0]);
        assert_eq!(u16::from_be_bytes([req6[6], req6[7]]), 7);
        assert_eq!(&req6[8..16], &payload);
    }

    #[test]
    fn parse_icmp_echo_reply_validates_dgram_and_outer_ipv4_replies() {
        let payload = *b"CMPG\x00\x00\x00\x09";

        // Linux/Android SOCK_DGRAM IPPROTO_ICMP reply (no outer IP header, kernel-rewritten ID)
        let mut reply4 = [0u8; 16];
        reply4[0] = 0; // Echo Reply
        reply4[1] = 0;
        reply4[4..6].copy_from_slice(&0xBEEFu16.to_be_bytes());
        reply4[6..8].copy_from_slice(&123u16.to_be_bytes());
        reply4[8..16].copy_from_slice(&payload);
        assert!(parse_icmp_echo_reply(&reply4, false, 123, &payload));
        assert!(!parse_icmp_echo_reply(&reply4, false, 124, &payload));
        assert!(!parse_icmp_echo_reply(&reply4, true, 123, &payload));

        // BSD/macOS outer 20-byte IPv4 header + ICMPv4 Echo Reply
        let mut wrapped = vec![0u8; 20];
        wrapped[0] = 0x45; // IPv4, IHL = 5 (20 bytes)
        wrapped[9] = 1; // Protocol = ICMP
        wrapped.extend_from_slice(&reply4);
        assert!(parse_icmp_echo_reply(&wrapped, false, 123, &payload));

        // ICMPv6 Echo Reply (type 129)
        let mut reply6 = [0u8; 16];
        reply6[0] = 129;
        reply6[1] = 0;
        reply6[6..8].copy_from_slice(&55u16.to_be_bytes());
        reply6[8..16].copy_from_slice(&payload);
        assert!(parse_icmp_echo_reply(&reply6, true, 55, &payload));
        assert!(!parse_icmp_echo_reply(&reply6, false, 55, &payload));

        // Wrong payload / truncated
        let mut bad_payload = reply4;
        bad_payload[15] ^= 0xFF;
        assert!(!parse_icmp_echo_reply(&bad_payload, false, 123, &payload));
        assert!(!parse_icmp_echo_reply(&reply4[..8], false, 123, &payload));
    }

    #[test]
    fn parse_ping_cli_rtt_ms_handles_unix_and_windows_outputs() {
        let linux = "PING 1.1.1.1 (1.1.1.1) 56(84) bytes of data.\n64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=14.6 ms\n";
        assert_eq!(parse_ping_cli_rtt_ms(linux), Some(15));

        let sub_ms = "64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=0.042 ms";
        assert_eq!(parse_ping_cli_rtt_ms(sub_ms), Some(1));

        let win_en = "Reply from 8.8.8.8: bytes=32 time=23ms TTL=117";
        assert_eq!(parse_ping_cli_rtt_ms(win_en), Some(23));

        let win_lt1 = "Reply from 127.0.0.1: bytes=32 time<1ms TTL=128";
        assert_eq!(parse_ping_cli_rtt_ms(win_lt1), Some(1));

        let win_zh = "来自 223.5.5.5 的回复: 字节=32 时间=18ms TTL=116";
        assert_eq!(parse_ping_cli_rtt_ms(win_zh), Some(18));

        let win_zh_lt1 = "来自 127.0.0.1 的回复: 字节=32 时间<1ms TTL=128";
        assert_eq!(parse_ping_cli_rtt_ms(win_zh_lt1), Some(1));

        assert_eq!(parse_ping_cli_rtt_ms("Request timed out."), None);
    }

    #[tokio::test]
    async fn probe_tcp_delay_ms_measures_loopback_and_rejects_invalid() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept = tokio::spawn(async move {
            let _ = listener.accept().await;
        });

        let rtt = probe_tcp_delay_ms("127.0.0.1", port, 1500, false).await;
        assert!(rtt.is_some_and(|ms| ms >= 1));
        assert_eq!(probe_tcp_delay_ms("", port, 1000, false).await, None);
        assert_eq!(probe_tcp_delay_ms("127.0.0.1", 0, 1000, false).await, None);

        accept.abort();
    }
}
