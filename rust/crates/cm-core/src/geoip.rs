use parking_lot::Mutex;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

const METADATA_MARKER: &[u8] = b"\xAB\xCD\xEFMaxMind.com";
const MAX_METADATA_SEARCH_BYTES: usize = 128 * 1024;
const DATA_SECTION_SEPARATOR_SIZE: usize = 16;
const MAX_DECODE_DEPTH: u8 = 16;
const MAX_DECODE_BUDGET: usize = 65_536;
const MAX_COLLECTION_ITEMS: usize = 10_000;
const MAX_MMDB_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CACHED_MMDBS: usize = 4;

/// Returns `true` when `ip` belongs to a LAN, loopback, link-local, multicast,
/// CGNAT (`100.64.0.0/10`), broadcast, unspecified, or IPv6 unique-local (`fc00::/7`) range.
pub fn is_lan_or_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_lan_or_private_ip(IpAddr::V4(mapped));
            }
            let s0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s0 & 0xFE00) == 0xFC00
                || (s0 & 0xFFC0) == 0xFE80
                || (s0 & 0xFFC0) == 0xFEC0
        }
    }
}

#[derive(Debug, Clone)]
enum MmdbValue {
    String(String),
    Uint(u64),
    Map(Vec<(String, MmdbValue)>),
    Array(Vec<MmdbValue>),
    Other,
}

/// Panic-free, pure-Rust MaxMind DB (`.mmdb`) and MetaCubeX (`geoip.metadb`) reader.
#[derive(Debug, Clone)]
pub struct MmdbReader {
    data: Vec<u8>,
    node_count: u32,
    record_size: u16,
    ip_version: u16,
    node_byte_size: usize,
    data_section_start: usize,
    metadata_marker_offset: usize,
    ipv4_start_node: u32,
    database_type: Option<String>,
}

impl MmdbReader {
    pub fn from_bytes(data: Vec<u8>) -> Option<Self> {
        if (data.len() as u64) > MAX_MMDB_BYTES {
            return None;
        }
        let search_start = data.len().saturating_sub(MAX_METADATA_SEARCH_BYTES);
        let rel_marker = data[search_start..]
            .windows(METADATA_MARKER.len())
            .rposition(|w| w == METADATA_MARKER)?;
        let metadata_marker_offset = search_start + rel_marker;
        let meta_start = metadata_marker_offset + METADATA_MARKER.len();
        let meta_slice = data.get(meta_start..)?;

        let mut budget = MAX_DECODE_BUDGET;
        let (meta_val, _) = decode_value(meta_slice, 0, 0, &mut budget)?;
        let MmdbValue::Map(meta_entries) = meta_val else {
            return None;
        };

        let mut node_count: Option<u32> = None;
        let mut record_size: Option<u16> = None;
        let mut ip_version: Option<u16> = None;
        let mut database_type: Option<String> = None;

        for (k, v) in meta_entries {
            match k.as_str() {
                "node_count" => {
                    if let MmdbValue::Uint(n) = v {
                        node_count = u32::try_from(n).ok();
                    }
                }
                "record_size" => {
                    if let MmdbValue::Uint(n) = v {
                        record_size = u16::try_from(n).ok();
                    }
                }
                "ip_version" => {
                    if let MmdbValue::Uint(n) = v {
                        ip_version = u16::try_from(n).ok();
                    }
                }
                "database_type" => {
                    if let MmdbValue::String(s) = v {
                        database_type = Some(s);
                    }
                }
                _ => {}
            }
        }

        let node_count = node_count.filter(|&n| n > 0)?;
        let record_size = record_size.filter(|&r| matches!(r, 24 | 28 | 32))?;
        let ip_version = ip_version.filter(|&v| matches!(v, 4 | 6))?;
        let node_byte_size = ((record_size as usize) * 2) / 8;
        let search_tree_size = (node_count as usize).checked_mul(node_byte_size)?;
        let data_section_start = search_tree_size.checked_add(DATA_SECTION_SEPARATOR_SIZE)?;
        if data_section_start > metadata_marker_offset {
            return None;
        }

        let mut reader = Self {
            data,
            node_count,
            record_size,
            ip_version,
            node_byte_size,
            data_section_start,
            metadata_marker_offset,
            ipv4_start_node: 0,
            database_type,
        };

        if ip_version == 6 {
            let mut node = 0u32;
            for _ in 0..96 {
                if node >= node_count {
                    break;
                }
                node = reader.read_record(node, 0)?;
            }
            reader.ipv4_start_node = node;
        }

        Some(reader)
    }

    pub fn from_file(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_MMDB_BYTES {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        Self::from_bytes(bytes)
    }

    pub fn node_count(&self) -> u32 {
        self.node_count
    }

    pub fn record_size(&self) -> u16 {
        self.record_size
    }

    pub fn ip_version(&self) -> u16 {
        self.ip_version
    }

    pub fn database_type(&self) -> Option<&str> {
        self.database_type.as_deref()
    }

    /// Looks up all uppercase ISO country codes / MetaCubeX tags associated with `ip`.
    pub fn lookup_country_codes(&self, ip: IpAddr) -> Vec<String> {
        let Some(data_offset) = self.lookup_data_offset(ip) else {
            return Vec::new();
        };
        let Some(data_section) = self
            .data
            .get(self.data_section_start..self.metadata_marker_offset)
        else {
            return Vec::new();
        };
        let mut budget = MAX_DECODE_BUDGET;
        let Some((value, _)) = decode_value(data_section, data_offset, 0, &mut budget) else {
            return Vec::new();
        };
        let mut codes = Vec::new();
        extract_country_codes(&value, &mut codes);
        codes
    }

    fn lookup_data_offset(&self, ip: IpAddr) -> Option<usize> {
        match (self.ip_version, ip) {
            (4, IpAddr::V4(v4)) => self.walk_bits(0, &v4.octets()),
            (4, IpAddr::V6(v6)) => {
                let mapped = v6.to_ipv4_mapped()?;
                self.walk_bits(0, &mapped.octets())
            }
            (6, IpAddr::V4(v4)) => self
                .walk_bits(self.ipv4_start_node, &v4.octets())
                .or_else(|| self.walk_bits(0, &v4.to_ipv6_mapped().octets())),
            (6, IpAddr::V6(v6)) => self.walk_bits(0, &v6.octets()).or_else(|| {
                let mapped = v6.to_ipv4_mapped()?;
                self.walk_bits(self.ipv4_start_node, &mapped.octets())
            }),
            _ => None,
        }
    }

    fn walk_bits(&self, start_node: u32, bytes: &[u8]) -> Option<usize> {
        let mut node = start_node;
        if node >= self.node_count {
            return self.resolve_terminal_record(node);
        }
        for &byte in bytes {
            for shift in (0..8).rev() {
                let bit = (byte >> shift) & 1;
                node = self.read_record(node, bit)?;
                if node >= self.node_count {
                    return self.resolve_terminal_record(node);
                }
            }
        }
        None
    }

    fn resolve_terminal_record(&self, record: u32) -> Option<usize> {
        if record <= self.node_count {
            return None;
        }
        let rel = (record as usize)
            .checked_sub(self.node_count as usize)?
            .checked_sub(DATA_SECTION_SEPARATOR_SIZE)?;
        let abs = self.data_section_start.checked_add(rel)?;
        (abs < self.metadata_marker_offset).then_some(rel)
    }

    fn read_record(&self, node: u32, bit: u8) -> Option<u32> {
        let offset = (node as usize).checked_mul(self.node_byte_size)?;
        let end = offset.checked_add(self.node_byte_size)?;
        let slice = self.data.get(offset..end)?;
        let rec = match self.record_size {
            24 => {
                let b = if bit == 0 { &slice[0..3] } else { &slice[3..6] };
                ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | (b[2] as u32)
            }
            28 => {
                let mid = slice[3] as u32;
                if bit == 0 {
                    ((mid & 0xF0) << 20)
                        | ((slice[0] as u32) << 16)
                        | ((slice[1] as u32) << 8)
                        | (slice[2] as u32)
                } else {
                    ((mid & 0x0F) << 24)
                        | ((slice[4] as u32) << 16)
                        | ((slice[5] as u32) << 8)
                        | (slice[6] as u32)
                }
            }
            32 => {
                let b = if bit == 0 { &slice[0..4] } else { &slice[4..8] };
                u32::from_be_bytes([b[0], b[1], b[2], b[3]])
            }
            _ => return None,
        };
        Some(rec)
    }
}

fn decode_value(
    section: &[u8],
    offset: usize,
    depth: u8,
    budget: &mut usize,
) -> Option<(MmdbValue, usize)> {
    if depth > MAX_DECODE_DEPTH || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let ctrl = *section.get(offset)?;
    let mut pos = offset + 1;
    let raw_type = ctrl >> 5;

    if raw_type == 1 {
        let size_bits = (ctrl >> 3) & 0x03;
        let low3 = (ctrl & 0x07) as usize;
        let (ptr, next_pos) = match size_bits {
            0 => {
                let b1 = *section.get(pos)? as usize;
                ((low3 << 8) | b1, pos + 1)
            }
            1 => {
                let b1 = *section.get(pos)? as usize;
                let b2 = *section.get(pos + 1)? as usize;
                (((low3 << 16) | (b1 << 8) | b2).checked_add(2048)?, pos + 2)
            }
            2 => {
                let b1 = *section.get(pos)? as usize;
                let b2 = *section.get(pos + 1)? as usize;
                let b3 = *section.get(pos + 2)? as usize;
                (
                    ((low3 << 24) | (b1 << 16) | (b2 << 8) | b3).checked_add(526_336)?,
                    pos + 3,
                )
            }
            3 => {
                let b1 = *section.get(pos)? as usize;
                let b2 = *section.get(pos + 1)? as usize;
                let b3 = *section.get(pos + 2)? as usize;
                let b4 = *section.get(pos + 3)? as usize;
                ((b1 << 24) | (b2 << 16) | (b3 << 8) | b4, pos + 4)
            }
            _ => return None,
        };
        let (val, _) = decode_value(section, ptr, depth + 1, budget)?;
        return Some((val, next_pos));
    }

    let data_type = if raw_type == 0 {
        let ext = *section.get(pos)?;
        pos += 1;
        7u16 + (ext as u16)
    } else {
        raw_type as u16
    };

    if data_type == 14 {
        return Some((MmdbValue::Other, pos));
    }

    let size_field = (ctrl & 0x1F) as usize;
    let size = match size_field {
        0..=28 => size_field,
        29 => {
            let b1 = *section.get(pos)? as usize;
            pos += 1;
            29 + b1
        }
        30 => {
            let b1 = *section.get(pos)? as usize;
            let b2 = *section.get(pos + 1)? as usize;
            pos += 2;
            285 + ((b1 << 8) | b2)
        }
        31 => {
            let b1 = *section.get(pos)? as usize;
            let b2 = *section.get(pos + 1)? as usize;
            let b3 = *section.get(pos + 2)? as usize;
            pos += 3;
            65_821 + ((b1 << 16) | (b2 << 8) | b3)
        }
        _ => return None,
    };

    match data_type {
        2 => {
            let end = pos.checked_add(size)?;
            let raw = section.get(pos..end)?;
            let s = std::str::from_utf8(raw).ok()?.to_string();
            Some((MmdbValue::String(s), end))
        }
        3 | 4 | 8 | 10 | 12 | 15 => {
            let end = pos.checked_add(size)?;
            section.get(pos..end)?;
            Some((MmdbValue::Other, end))
        }
        5 | 6 | 9 => {
            if size > 8 {
                return None;
            }
            let end = pos.checked_add(size)?;
            let bytes = section.get(pos..end)?;
            let mut val = 0u64;
            for &b in bytes {
                val = (val << 8) | (b as u64);
            }
            Some((MmdbValue::Uint(val), end))
        }
        13 => Some((MmdbValue::Other, pos)),
        7 => {
            if size > MAX_COLLECTION_ITEMS {
                return None;
            }
            let mut entries = Vec::with_capacity(size.min(64));
            for _ in 0..size {
                let (k, next_pos) = decode_value(section, pos, depth + 1, budget)?;
                let (v, next_pos) = decode_value(section, next_pos, depth + 1, budget)?;
                pos = next_pos;
                if let MmdbValue::String(key_str) = k {
                    entries.push((key_str, v));
                }
            }
            Some((MmdbValue::Map(entries), pos))
        }
        11 => {
            if size > MAX_COLLECTION_ITEMS {
                return None;
            }
            let mut items = Vec::with_capacity(size.min(64));
            for _ in 0..size {
                let (item, next_pos) = decode_value(section, pos, depth + 1, budget)?;
                pos = next_pos;
                items.push(item);
            }
            Some((MmdbValue::Array(items), pos))
        }
        _ => None,
    }
}

fn push_unique_code(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let upper = trimmed.to_ascii_uppercase();
    if !out.contains(&upper) {
        out.push(upper);
    }
}

fn extract_iso_code_from_value(val: &MmdbValue, out: &mut Vec<String>) {
    match val {
        MmdbValue::String(s) => push_unique_code(out, s),
        MmdbValue::Array(items) => {
            for item in items {
                extract_iso_code_from_value(item, out);
            }
        }
        MmdbValue::Map(entries) => {
            for (k, v) in entries {
                if k.eq_ignore_ascii_case("iso_code") || k.eq_ignore_ascii_case("code") {
                    extract_iso_code_from_value(v, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_country_codes(val: &MmdbValue, out: &mut Vec<String>) {
    match val {
        MmdbValue::String(s) => push_unique_code(out, s),
        MmdbValue::Array(items) => {
            for item in items {
                extract_country_codes(item, out);
            }
        }
        MmdbValue::Map(entries) => {
            for key_name in ["country", "registered_country", "represented_country"] {
                if let Some((_, sub)) = entries.iter().find(|(k, _)| k == key_name) {
                    extract_iso_code_from_value(sub, out);
                    if !out.is_empty() {
                        return;
                    }
                }
            }
            for (k, v) in entries {
                if k.eq_ignore_ascii_case("iso_code") || k.eq_ignore_ascii_case("code") {
                    extract_iso_code_from_value(v, out);
                }
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileCacheKey {
    path: PathBuf,
    len: u64,
    mtime: Option<SystemTime>,
}

fn file_cache_key(path: &Path) -> Option<FileCacheKey> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    Some(FileCacheKey {
        path: path.to_path_buf(),
        len: meta.len(),
        mtime: meta.modified().ok(),
    })
}

type MmdbCacheEntries = Vec<(FileCacheKey, Arc<MmdbReader>)>;
static MMDB_CACHE: OnceLock<Mutex<MmdbCacheEntries>> = OnceLock::new();

pub fn load_cached_mmdb(path: &Path) -> Option<Arc<MmdbReader>> {
    let key = file_cache_key(path)?;
    if key.len > MAX_MMDB_BYTES {
        return None;
    }
    let cache = MMDB_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    {
        let mut guard = cache.lock();
        if let Some(pos) = guard.iter().position(|(k, _)| k == &key) {
            let entry = guard.remove(pos);
            let reader = Arc::clone(&entry.1);
            guard.push(entry);
            return Some(reader);
        }
    }

    let reader = Arc::new(MmdbReader::from_file(path)?);
    let mut guard = cache.lock();
    guard.retain(|(k, _)| k.path != key.path);
    if guard.len() >= MAX_CACHED_MMDBS {
        guard.remove(0);
    }
    guard.push((key, Arc::clone(&reader)));
    Some(reader)
}

/// Clears all cached MaxMind/MetaCubeX GeoIP databases from memory.
pub fn clear_mmdb_cache() {
    if let Some(cache) = MMDB_CACHE.get() {
        cache.lock().clear();
    }
}

pub fn candidate_mmdb_paths(data_dir: &Path) -> Vec<PathBuf> {
    let work = crate::dirs::work_dir(data_dir);
    vec![
        work.join("country.mmdb"),
        work.join("geoip.metadb"),
        data_dir.join("country.mmdb"),
        data_dir.join("geoip.metadb"),
    ]
}

pub fn lookup_ip_matches_geoip_code(data_dir: &Path, ip: IpAddr, expected_code: &str) -> bool {
    let target = expected_code.trim().to_ascii_uppercase();
    if target.is_empty() {
        return false;
    }
    let target_is_iso2 = target.len() == 2 && target.bytes().all(|b| b.is_ascii_alphabetic());

    for path in candidate_mmdb_paths(data_dir) {
        let Some(reader) = load_cached_mmdb(&path) else {
            continue;
        };
        let codes = reader.lookup_country_codes(ip);
        if codes.iter().any(|c| c == &target) {
            return true;
        }
        if target_is_iso2
            && codes
                .iter()
                .any(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_mmdb_cache_empties_cached_entries_cleanly() {
        clear_mmdb_cache();
        if let Some(cache) = MMDB_CACHE.get() {
            assert!(cache.lock().is_empty());
        }
    }
}
