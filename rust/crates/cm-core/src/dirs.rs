use anyhow::{Context, Result};
use cm_types::{AppConfig, ControledMihomoConfig, ProfileConfig};
use serde::{de::DeserializeOwned, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

const REQUIRED_SUBDIRS: &[&str] = &["profiles", "rules", "work", "logs", "ipc"];

#[cfg(unix)]
fn enforce_private_dir_mode(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o700);
    fs::set_permissions(dir, perms)
        .with_context(|| format!("failed to set 0700 permissions on {}", dir.display()))
}

#[cfg(not(unix))]
fn enforce_private_dir_mode(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Ensures `profiles/`, `rules/`, `work/`, `logs/`, and `ipc/` (`0700` on Unix) exist under `data_dir`.
pub fn ensure_data_subdirs(data_dir: &Path) -> Result<()> {
    fs::create_dir_all(data_dir).with_context(|| {
        format!(
            "failed to create data root directory {}",
            data_dir.display()
        )
    })?;
    for sub in REQUIRED_SUBDIRS {
        let sub_path = data_dir.join(sub);
        fs::create_dir_all(&sub_path).with_context(|| {
            format!("failed to create data subdirectory {}", sub_path.display())
        })?;
        if *sub == "ipc" {
            enforce_private_dir_mode(&sub_path)?;
        }
    }
    Ok(())
}

/// Creates `<data_dir>/ipc/` with `0700` mode on Unix and returns `<data_dir>/ipc/mihomo.sock`.
pub fn ipc_socket_path(data_dir: &Path) -> Result<PathBuf> {
    let dir = ipc_dir(data_dir);
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create IPC socket directory {}", dir.display()))?;
    enforce_private_dir_mode(&dir)?;
    Ok(dir.join("mihomo.sock"))
}

/// Atomically writes `bytes` to `path` via sibling temp file + `sync_all` + `rename`.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create parent directory {}", parent.display()))?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("target");
    let pid = std::process::id();
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));

    let write_res = (|| -> Result<()> {
        let mut file = File::create(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to fsync temp file {}", tmp_path.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(rename_err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(rename_err).with_context(|| {
            format!(
                "failed to atomically replace {} from {}",
                path.display(),
                tmp_path.display()
            )
        });
    }

    Ok(())
}

pub fn atomic_write_str(path: &Path, content: &str) -> Result<()> {
    atomic_write(path, content.as_bytes())
}

/// Validates that `id` is a single safe `Component::Normal` filename without path separators.
pub fn validate_safe_id(id: &str) -> Result<&str> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', ':', '\0'])
    {
        anyhow::bail!("invalid identifier (path separator or reserved name): '{id}'");
    }

    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => anyhow::bail!("invalid identifier (must be a single normal path component): '{id}'"),
    }
}

/// Canonicalizes `candidate` and verifies it is a regular file contained inside `root_dir`.
pub fn canonicalize_contained_file(root_dir: &Path, candidate: &Path) -> Option<PathBuf> {
    let canonical_root = fs::canonicalize(root_dir).ok()?;
    let canonical_file = fs::canonicalize(candidate).ok()?;
    if canonical_file.starts_with(&canonical_root) && canonical_file.is_file() {
        Some(canonical_file)
    } else {
        None
    }
}

/// Copies a non-empty corrupted YAML file to `<filename>.bak.<unix_ts>` and logs an error.
pub fn backup_corrupted_yaml(path: &Path) -> Result<Option<PathBuf>> {
    if !path.is_file() {
        return Ok(None);
    }

    let raw_bytes = fs::read(path)
        .with_context(|| format!("failed to read corrupted YAML file {}", path.display()))?;
    if raw_bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }

    let unix_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.yaml");
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut bak_path = parent.join(format!("{file_name}.bak.{unix_ts}"));
    if bak_path.exists() {
        let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        bak_path = parent.join(format!("{file_name}.bak.{unix_ts}.{seq}"));
    }

    fs::copy(path, &bak_path).with_context(|| {
        format!(
            "failed to backup corrupted YAML {} to {}",
            path.display(),
            bak_path.display()
        )
    })?;

    tracing::error!(
        original = %path.display(),
        backup = %bak_path.display(),
        "backed up corrupted YAML configuration before falling back to defaults"
    );

    Ok(Some(bak_path))
}

pub fn app_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.yaml")
}

pub fn mihomo_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mihomo.yaml")
}

pub fn selected_nodes_path(data_dir: &Path) -> PathBuf {
    data_dir.join("selected_nodes.yaml")
}

pub fn delay_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("delay_cache.yaml")
}

pub fn updates_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("updates")
}

pub fn update_check_ts_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update_check_ts.txt")
}

pub fn ignored_update_version_path(data_dir: &Path) -> PathBuf {
    data_dir.join("ignored_update_version.txt")
}

pub fn profile_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("profile.yaml")
}

pub fn profiles_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("profiles")
}

pub fn profile_file_path(data_dir: &Path, id: &str) -> PathBuf {
    profiles_dir(data_dir).join(format!("{id}.yaml"))
}

pub fn work_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("work")
}

pub fn work_config_path(data_dir: &Path) -> PathBuf {
    work_dir(data_dir).join("config.yaml")
}

pub fn logs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

pub fn ipc_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("ipc")
}

pub fn load_or_init_yaml<T>(path: &Path) -> Result<T>
where
    T: DeserializeOwned + Serialize + Default,
{
    if !path.exists() {
        let default_val = T::default();
        save_yaml(path, &default_val)?;
        return Ok(default_val);
    }

    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read YAML config {}", path.display()))?;
    if raw.trim().is_empty() {
        let default_val = T::default();
        save_yaml(path, &default_val)?;
        return Ok(default_val);
    }

    let val: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw)
        .with_context(|| format!("invalid YAML syntax in {}", path.display()))?;
    if val.is_null() {
        let default_val = T::default();
        save_yaml(path, &default_val)?;
        return Ok(default_val);
    }

    serde_yaml_ng::from_value(val)
        .with_context(|| format!("failed to deserialize YAML config {}", path.display()))
}

pub fn save_yaml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let serialized = serde_yaml_ng::to_string(value)
        .with_context(|| format!("failed to serialize YAML for {}", path.display()))?;
    atomic_write_str(path, &serialized)
}

pub fn load_or_init_app_config(data_dir: &Path) -> Result<AppConfig> {
    load_or_init_yaml(&app_config_path(data_dir))
}

pub fn save_app_config(data_dir: &Path, cfg: &AppConfig) -> Result<()> {
    save_yaml(&app_config_path(data_dir), cfg)
}

pub fn load_or_init_mihomo_config(data_dir: &Path) -> Result<ControledMihomoConfig> {
    load_or_init_yaml(&mihomo_config_path(data_dir))
}

pub fn save_mihomo_config(data_dir: &Path, cfg: &ControledMihomoConfig) -> Result<()> {
    save_yaml(&mihomo_config_path(data_dir), cfg)
}

pub fn load_or_init_profile_config(data_dir: &Path) -> Result<ProfileConfig> {
    load_or_init_yaml(&profile_config_path(data_dir))
}

pub fn save_profile_config(data_dir: &Path, cfg: &ProfileConfig) -> Result<()> {
    save_yaml(&profile_config_path(data_dir), cfg)
}

pub type SelectedNodesMap =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

pub fn load_selected_nodes(data_dir: &Path) -> SelectedNodesMap {
    let path = selected_nodes_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return SelectedNodesMap::new();
    };
    serde_yaml_ng::from_str(&raw).unwrap_or_default()
}

pub fn save_selected_nodes(data_dir: &Path, map: &SelectedNodesMap) -> Result<()> {
    save_yaml(&selected_nodes_path(data_dir), map)
}

pub const DELAY_CACHE_TTL_SECS: u64 = 1800; // 30 minutes

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CachedDelayEntry {
    pub delay_ms: Option<u32>,
    pub alive: bool,
    pub updated_at: u64,
}

pub type DelayCacheMap = std::collections::BTreeMap<String, CachedDelayEntry>;

pub fn load_delay_cache(data_dir: &Path, now_secs: u64) -> DelayCacheMap {
    let path = delay_cache_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return DelayCacheMap::new();
    };
    let mut map: DelayCacheMap = serde_yaml_ng::from_str(&raw).unwrap_or_default();
    map.retain(|_, entry| now_secs.saturating_sub(entry.updated_at) <= DELAY_CACHE_TTL_SECS);
    map
}

pub fn save_delay_cache(data_dir: &Path, map: &DelayCacheMap) -> Result<()> {
    save_yaml(&delay_cache_path(data_dir), map)
}

pub fn load_last_update_check_secs(data_dir: &Path) -> u64 {
    fs::read_to_string(update_check_ts_path(data_dir))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

pub fn save_last_update_check_secs(data_dir: &Path, ts_secs: u64) -> Result<()> {
    atomic_write_str(&update_check_ts_path(data_dir), &ts_secs.to_string())
}

pub fn load_ignored_update_version(data_dir: &Path) -> String {
    fs::read_to_string(ignored_update_version_path(data_dir))
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn save_ignored_update_version(data_dir: &Path, version: &str) -> Result<()> {
    atomic_write_str(&ignored_update_version_path(data_dir), version.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("cm_core_dirs_{tag}_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn validate_safe_id_blocks_traversal_and_separators() {
        assert_eq!(validate_safe_id("abc123").unwrap(), "abc123");
        assert_eq!(validate_safe_id("my-profile_01").unwrap(), "my-profile_01");
        assert!(validate_safe_id("").is_err());
        assert!(validate_safe_id(".").is_err());
        assert!(validate_safe_id("..").is_err());
        assert!(validate_safe_id("../escape").is_err());
        assert!(validate_safe_id("a/b").is_err());
        assert!(validate_safe_id(r"a\b").is_err());
        assert!(validate_safe_id("C:evil").is_err());
        assert!(validate_safe_id("bad\0id").is_err());
    }

    #[test]
    fn canonicalize_contained_file_rejects_outside_files() {
        let root = make_temp_dir("contain");
        let outside = make_temp_dir("outside");
        let inside_file = root.join("work").join("ok.yaml");
        atomic_write_str(&inside_file, "mode: rule\n").unwrap();
        let outside_file = outside.join("secret.yaml");
        atomic_write_str(&outside_file, "secret: 1\n").unwrap();

        assert!(canonicalize_contained_file(&root, &inside_file).is_some());
        assert!(canonicalize_contained_file(&root, &outside_file).is_none());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn ensure_subdirs_ipc_socket_and_corrupted_backup_work() {
        let root = make_temp_dir("subdirs");
        ensure_data_subdirs(&root).unwrap();
        assert!(profiles_dir(&root).is_dir());
        assert!(work_dir(&root).is_dir());
        assert!(logs_dir(&root).is_dir());

        let sock = ipc_socket_path(&root).unwrap();
        assert_eq!(sock, root.join("ipc").join("mihomo.sock"));

        let bad_cfg = app_config_path(&root);
        atomic_write_str(&bad_cfg, ":\n  - [broken").unwrap();
        assert!(load_or_init_app_config(&root).is_err());
        let bak = backup_corrupted_yaml(&bad_cfg)
            .unwrap()
            .expect("backup created");
        assert!(bak.is_file());

        let _ = fs::remove_dir_all(&root);
    }
}
