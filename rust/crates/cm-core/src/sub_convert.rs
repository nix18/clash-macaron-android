use base64::Engine;
use serde_yaml_ng::{Mapping, Value};
use std::collections::{HashMap, HashSet};

fn ykey(s: &str) -> Value {
    Value::String(s.to_string())
}

fn ystr(s: impl Into<String>) -> Value {
    Value::String(s.into())
}

/// Decodes RFC 3986 `%XX` octets without mangling `+`.
pub(crate) fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Attempts tolerant Base64 decoding (standard or URL-safe, padded or unpadded, ignoring whitespace).
pub(crate) fn decode_base64_flexible(raw: &str) -> Option<String> {
    let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() < 8 {
        return None;
    }
    if !compact
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'='))
    {
        return None;
    }
    let trimmed = compact.trim_end_matches('=');
    if trimmed.len() % 4 == 1 {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed))
        .ok()?;
    String::from_utf8(decoded).ok()
}

/// Returns `true` when `raw` appears to contain top-level Clash/Mihomo YAML keys,
/// allowing tolerant passthrough to Mihomo's Go `yaml.v3` parser even when strict
/// YAML 1.2 parsers (like `serde_yaml_ng`) stumble on duplicate keys or YAML 1.1 quirks.
pub(crate) fn looks_like_clash_yaml(raw: &str) -> bool {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut hits = 0usize;
    for line in clean.lines().take(400) {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, _)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if matches!(
            key,
            "proxies"
                | "proxy-groups"
                | "proxy-providers"
                | "rules"
                | "rule-providers"
                | "mixed-port"
                | "port"
                | "socks-port"
                | "redir-port"
                | "tproxy-port"
                | "allow-lan"
                | "mode"
                | "dns"
                | "sniffer"
                | "tun"
                | "hosts"
        ) {
            hits += 1;
            if hits >= 2
                || matches!(
                    key,
                    "proxies" | "proxy-groups" | "proxy-providers" | "rule-providers"
                )
            {
                return true;
            }
        }
    }
    false
}

/// Converts a newline-separated list of proxy URIs (`ss://`, `vmess://`, `vless://`,
/// `trojan://`, `hysteria2://`, `hy2://`, `tuic://`, `socks5://`, `socks://`) into a
/// complete Mihomo YAML profile with `Proxy` + `Auto` groups and safe LAN bypass rules.
pub(crate) fn convert_proxy_uris_to_clash_yaml(text: &str) -> Option<String> {
    let mut proxies: Vec<Value> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut used_names: HashSet<String> = HashSet::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parsed = if line.starts_with("ss://") {
            parse_ss_uri(line)
        } else if line.starts_with("vmess://") {
            parse_vmess_uri(line)
        } else if line.starts_with("vless://") {
            parse_vless_uri(line)
        } else if line.starts_with("trojan://") {
            parse_trojan_uri(line)
        } else if line.starts_with("hysteria2://") || line.starts_with("hy2://") {
            parse_hysteria2_uri(line)
        } else if line.starts_with("tuic://") {
            parse_tuic_uri(line)
        } else if line.starts_with("socks5://") || line.starts_with("socks://") {
            parse_socks5_uri(line)
        } else {
            None
        };

        let Some(mut map) = parsed else {
            continue;
        };
        let base_name = map
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Node {}", proxies.len() + 1));
        let unique = make_unique_name(&base_name, &mut used_names);
        map.insert(ykey("name"), ystr(unique.clone()));
        names.push(unique);
        proxies.push(Value::Mapping(map));
    }

    if proxies.is_empty() {
        return None;
    }

    let mut select_members = vec![ystr("Auto")];
    select_members.extend(names.iter().cloned().map(ystr));
    select_members.push(ystr("DIRECT"));

    let mut select_group = Mapping::new();
    select_group.insert(ykey("name"), ystr("Proxy"));
    select_group.insert(ykey("type"), ystr("select"));
    select_group.insert(ykey("proxies"), Value::Sequence(select_members));

    let mut auto_group = Mapping::new();
    auto_group.insert(ykey("name"), ystr("Auto"));
    auto_group.insert(ykey("type"), ystr("url-test"));
    auto_group.insert(ykey("url"), ystr("http://www.gstatic.com/generate_204"));
    auto_group.insert(ykey("interval"), Value::Number(300u64.into()));
    auto_group.insert(
        ykey("proxies"),
        Value::Sequence(names.into_iter().map(ystr).collect()),
    );

    let mut root = Mapping::new();
    root.insert(ykey("mode"), ystr("rule"));
    root.insert(ykey("proxies"), Value::Sequence(proxies));
    root.insert(
        ykey("proxy-groups"),
        Value::Sequence(vec![
            Value::Mapping(select_group),
            Value::Mapping(auto_group),
        ]),
    );
    root.insert(
        ykey("rules"),
        Value::Sequence(vec![
            ystr("IP-CIDR,127.0.0.0/8,DIRECT,no-resolve"),
            ystr("IP-CIDR,10.0.0.0/8,DIRECT,no-resolve"),
            ystr("IP-CIDR,172.16.0.0/12,DIRECT,no-resolve"),
            ystr("IP-CIDR,192.168.0.0/16,DIRECT,no-resolve"),
            ystr("MATCH,Proxy"),
        ]),
    );

    serde_yaml_ng::to_string(&Value::Mapping(root)).ok()
}

fn make_unique_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base} {n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn parse_query_map(url: &url::Url) -> HashMap<String, String> {
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn query_bool(params: &HashMap<String, String>, keys: &[&str]) -> bool {
    keys.iter().any(|k| {
        params.get(*k).is_some_and(|v| {
            let low = v.trim().to_ascii_lowercase();
            matches!(low.as_str(), "1" | "true" | "yes")
        })
    })
}

fn fragment_name(url: &url::Url, fallback_host: &str, port: u16) -> String {
    url.fragment()
        .map(percent_decode_utf8)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{fallback_host}:{port}"))
}

fn parse_ss_uri(line: &str) -> Option<Mapping> {
    let rest = line.strip_prefix("ss://")?;
    let (without_frag, frag) = match rest.split_once('#') {
        Some((l, r)) => (l, Some(percent_decode_utf8(r))),
        None => (rest, None),
    };
    let (main_part, _query_part) = match without_frag.split_once('?') {
        Some((l, r)) => (l, Some(r)),
        None => (without_frag, None),
    };

    let (method, password, host, port) =
        if let Some((userinfo, hostport)) = main_part.split_once('@') {
            let decoded_ui =
                decode_base64_flexible(userinfo).unwrap_or_else(|| percent_decode_utf8(userinfo));
            let (cipher, pass) = decoded_ui.split_once(':')?;
            let (h, p) = split_host_port(hostport)?;
            (cipher.to_string(), pass.to_string(), h, p)
        } else {
            let decoded = decode_base64_flexible(main_part)?;
            let (userinfo, hostport) = decoded.rsplit_once('@')?;
            let (cipher, pass) = userinfo.split_once(':')?;
            let (h, p) = split_host_port(hostport)?;
            (cipher.to_string(), pass.to_string(), h, p)
        };

    if method.is_empty() || host.is_empty() || port == 0 {
        return None;
    }
    let name = frag
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{host}:{port}"));

    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(name));
    map.insert(ykey("type"), ystr("ss"));
    map.insert(ykey("server"), ystr(host));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    map.insert(ykey("cipher"), ystr(method));
    map.insert(ykey("password"), ystr(password));
    map.insert(ykey("udp"), Value::Bool(true));
    Some(map)
}

fn split_host_port(hostport: &str) -> Option<(String, u16)> {
    let clean = hostport.trim().trim_end_matches('/');
    if let Some(rest) = clean.strip_prefix('[') {
        let (ip, port_part) = rest.split_once("]:")?;
        let port = port_part.parse::<u16>().ok()?;
        return Some((ip.to_string(), port));
    }
    let (host, port_str) = clean.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    Some((host.to_string(), port))
}

fn parse_vmess_uri(line: &str) -> Option<Mapping> {
    let encoded = line.strip_prefix("vmess://")?.trim();
    let json_str = decode_base64_flexible(encoded)?;
    let obj: serde_json::Value = serde_json::from_str(&json_str).ok()?;
    let server = obj.get("add")?.as_str()?.trim();
    let port = match obj.get("port")? {
        serde_json::Value::Number(n) => n.as_u64().and_then(|p| u16::try_from(p).ok())?,
        serde_json::Value::String(s) => s.trim().parse::<u16>().ok()?,
        _ => return None,
    };
    let uuid = obj.get("id")?.as_str()?.trim();
    if server.is_empty() || port == 0 || uuid.is_empty() {
        return None;
    }
    let alter_id = match obj.get("aid") {
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    };
    let cipher = obj
        .get("scy")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let name = obj
        .get("ps")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{server}:{port}"));

    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(name));
    map.insert(ykey("type"), ystr("vmess"));
    map.insert(ykey("server"), ystr(server));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    map.insert(ykey("uuid"), ystr(uuid));
    map.insert(ykey("alterId"), Value::Number(alter_id.into()));
    map.insert(ykey("cipher"), ystr(cipher));
    map.insert(ykey("udp"), Value::Bool(true));

    let tls_val = obj
        .get("tls")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if tls_val == "tls" || tls_val == "1" || tls_val == "true" {
        map.insert(ykey("tls"), Value::Bool(true));
        if let Some(sni) = obj
            .get("sni")
            .or_else(|| obj.get("host"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            map.insert(ykey("servername"), ystr(sni));
        }
    }

    let net = obj
        .get("net")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("tcp")
        .trim()
        .to_ascii_lowercase();
    let host = obj
        .get("host")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let path = obj
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    apply_transport_opts(&mut map, &net, host, path);
    Some(map)
}

fn parse_vless_uri(line: &str) -> Option<Mapping> {
    let url = url::Url::parse(line).ok()?;
    let host = url.host_str()?.trim();
    let port = url.port()?;
    let uuid = percent_decode_utf8(url.username());
    if host.is_empty() || uuid.is_empty() {
        return None;
    }
    let params = parse_query_map(&url);
    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(fragment_name(&url, host, port)));
    map.insert(ykey("type"), ystr("vless"));
    map.insert(ykey("server"), ystr(host));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    map.insert(ykey("uuid"), ystr(uuid));
    map.insert(ykey("udp"), Value::Bool(true));

    let security = params
        .get("security")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if security == "tls" || security == "reality" {
        map.insert(ykey("tls"), Value::Bool(true));
    }
    if let Some(sni) = params
        .get("sni")
        .or_else(|| params.get("peer"))
        .filter(|s| !s.is_empty())
    {
        map.insert(ykey("servername"), ystr(sni.clone()));
    }
    if let Some(fp) = params.get("fp").filter(|s| !s.is_empty()) {
        map.insert(ykey("client-fingerprint"), ystr(fp.clone()));
    }
    if let Some(flow) = params.get("flow").filter(|s| !s.is_empty()) {
        map.insert(ykey("flow"), ystr(flow.clone()));
    }
    if query_bool(&params, &["allowInsecure", "insecure"]) {
        map.insert(ykey("skip-cert-verify"), Value::Bool(true));
    }
    if security == "reality" {
        let mut reality = Mapping::new();
        if let Some(pbk) = params.get("pbk").filter(|s| !s.is_empty()) {
            reality.insert(ykey("public-key"), ystr(pbk.clone()));
        }
        if let Some(sid) = params.get("sid").filter(|s| !s.is_empty()) {
            reality.insert(ykey("short-id"), ystr(sid.clone()));
        }
        if !reality.is_empty() {
            map.insert(ykey("reality-opts"), Value::Mapping(reality));
        }
    }

    let net = params
        .get("type")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "tcp".to_string());
    let ws_host = params.get("host").map(String::as_str).unwrap_or("");
    let path = params
        .get("path")
        .or_else(|| params.get("serviceName"))
        .map(String::as_str)
        .unwrap_or("");
    apply_transport_opts(&mut map, &net, ws_host, path);
    Some(map)
}

fn parse_trojan_uri(line: &str) -> Option<Mapping> {
    let url = url::Url::parse(line).ok()?;
    let host = url.host_str()?.trim();
    let port = url.port().unwrap_or(443);
    let password = percent_decode_utf8(url.username());
    if host.is_empty() || password.is_empty() {
        return None;
    }
    let params = parse_query_map(&url);
    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(fragment_name(&url, host, port)));
    map.insert(ykey("type"), ystr("trojan"));
    map.insert(ykey("server"), ystr(host));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    map.insert(ykey("password"), ystr(password));
    map.insert(ykey("udp"), Value::Bool(true));

    if let Some(sni) = params
        .get("sni")
        .or_else(|| params.get("peer"))
        .filter(|s| !s.is_empty())
    {
        map.insert(ykey("sni"), ystr(sni.clone()));
    }
    if query_bool(&params, &["allowInsecure", "insecure"]) {
        map.insert(ykey("skip-cert-verify"), Value::Bool(true));
    }
    let net = params
        .get("type")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "tcp".to_string());
    let ws_host = params.get("host").map(String::as_str).unwrap_or("");
    let path = params
        .get("path")
        .or_else(|| params.get("serviceName"))
        .map(String::as_str)
        .unwrap_or("");
    apply_transport_opts(&mut map, &net, ws_host, path);
    Some(map)
}

fn parse_hysteria2_uri(line: &str) -> Option<Mapping> {
    let normalized = if let Some(rest) = line.strip_prefix("hy2://") {
        format!("hysteria2://{rest}")
    } else {
        line.to_string()
    };
    let url = url::Url::parse(&normalized).ok()?;
    let host = url.host_str()?.trim();
    let port = url.port().unwrap_or(443);
    let auth = if let Some(pass) = url.password() {
        format!(
            "{}:{}",
            percent_decode_utf8(url.username()),
            percent_decode_utf8(pass)
        )
    } else {
        percent_decode_utf8(url.username())
    };
    if host.is_empty() || auth.is_empty() {
        return None;
    }
    let params = parse_query_map(&url);
    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(fragment_name(&url, host, port)));
    map.insert(ykey("type"), ystr("hysteria2"));
    map.insert(ykey("server"), ystr(host));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    map.insert(ykey("password"), ystr(auth));
    if let Some(sni) = params.get("sni").filter(|s| !s.is_empty()) {
        map.insert(ykey("sni"), ystr(sni.clone()));
    }
    if query_bool(&params, &["insecure", "allowInsecure"]) {
        map.insert(ykey("skip-cert-verify"), Value::Bool(true));
    }
    if let Some(obfs) = params.get("obfs").filter(|s| !s.is_empty()) {
        map.insert(ykey("obfs"), ystr(obfs.clone()));
        if let Some(obfs_pw) = params.get("obfs-password").filter(|s| !s.is_empty()) {
            map.insert(ykey("obfs-password"), ystr(obfs_pw.clone()));
        }
    }
    if let Some(mport) = params.get("mport").filter(|s| !s.is_empty()) {
        map.insert(ykey("ports"), ystr(mport.clone()));
    }
    Some(map)
}

fn parse_tuic_uri(line: &str) -> Option<Mapping> {
    let url = url::Url::parse(line).ok()?;
    let host = url.host_str()?.trim();
    let port = url.port().unwrap_or(443);
    let uuid = percent_decode_utf8(url.username());
    let password = url.password().map(percent_decode_utf8).unwrap_or_default();
    if host.is_empty() || uuid.is_empty() {
        return None;
    }
    let params = parse_query_map(&url);
    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(fragment_name(&url, host, port)));
    map.insert(ykey("type"), ystr("tuic"));
    map.insert(ykey("server"), ystr(host));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    map.insert(ykey("uuid"), ystr(uuid));
    if !password.is_empty() {
        map.insert(ykey("password"), ystr(password));
    }
    if let Some(sni) = params.get("sni").filter(|s| !s.is_empty()) {
        map.insert(ykey("sni"), ystr(sni.clone()));
    }
    if let Some(cc) = params.get("congestion_control").filter(|s| !s.is_empty()) {
        map.insert(ykey("congestion-controller"), ystr(cc.clone()));
    }
    if let Some(alpn) = params.get("alpn").filter(|s| !s.is_empty()) {
        let items: Vec<Value> = alpn
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ystr)
            .collect();
        if !items.is_empty() {
            map.insert(ykey("alpn"), Value::Sequence(items));
        }
    }
    if query_bool(&params, &["allow_insecure", "allowInsecure", "insecure"]) {
        map.insert(ykey("skip-cert-verify"), Value::Bool(true));
    }
    map.insert(ykey("udp"), Value::Bool(true));
    Some(map)
}

fn parse_socks5_uri(line: &str) -> Option<Mapping> {
    let url = url::Url::parse(line).ok()?;
    let host = url.host_str()?.trim();
    let port = url.port().unwrap_or(1080);
    if host.is_empty() {
        return None;
    }
    let mut map = Mapping::new();
    map.insert(ykey("name"), ystr(fragment_name(&url, host, port)));
    map.insert(ykey("type"), ystr("socks5"));
    map.insert(ykey("server"), ystr(host));
    map.insert(ykey("port"), Value::Number(u64::from(port).into()));
    if !url.username().is_empty() {
        map.insert(ykey("username"), ystr(percent_decode_utf8(url.username())));
    }
    if let Some(pass) = url.password() {
        map.insert(ykey("password"), ystr(percent_decode_utf8(pass)));
    }
    map.insert(ykey("udp"), Value::Bool(true));
    Some(map)
}

fn apply_transport_opts(map: &mut Mapping, net: &str, host: &str, path: &str) {
    match net {
        "ws" => {
            map.insert(ykey("network"), ystr("ws"));
            let mut ws = Mapping::new();
            ws.insert(ykey("path"), ystr(if path.is_empty() { "/" } else { path }));
            if !host.is_empty() {
                let mut headers = Mapping::new();
                headers.insert(ykey("Host"), ystr(host));
                ws.insert(ykey("headers"), Value::Mapping(headers));
            }
            map.insert(ykey("ws-opts"), Value::Mapping(ws));
        }
        "grpc" => {
            map.insert(ykey("network"), ystr("grpc"));
            if !path.is_empty() {
                let mut grpc = Mapping::new();
                grpc.insert(ykey("grpc-service-name"), ystr(path));
                map.insert(ykey("grpc-opts"), Value::Mapping(grpc));
            }
        }
        "h2" | "http" => {
            map.insert(ykey("network"), ystr("h2"));
            let mut h2 = Mapping::new();
            if !path.is_empty() {
                h2.insert(ykey("path"), ystr(path));
            }
            if !host.is_empty() {
                h2.insert(ykey("host"), Value::Sequence(vec![ystr(host)]));
            }
            if !h2.is_empty() {
                map.insert(ykey("h2-opts"), Value::Mapping(h2));
            }
        }
        _ => {}
    }
}
