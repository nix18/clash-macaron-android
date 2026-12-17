use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read;
use std::path::Path;

fn normalize_sha256_hex(raw: &str, label: &str) -> Result<String> {
    let token = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("{label} is not a valid 64-char SHA-256 hex digest: '{token}'");
    }
    Ok(token)
}

/// Extracts and validates the 64-character hex digest from a `.sha256` sidecar file.
pub fn parse_sha256_sidecar(raw: &str) -> Result<String> {
    normalize_sha256_hex(raw, "sidecar .sha256")
}

/// Computes the lowercase 64-character SHA-256 hex digest of a file on disk.
pub fn compute_file_sha256_hex(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .with_context(|| format!("failed to open file for SHA-256: {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("failed to read file for SHA-256: {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Enforces strict triple SHA-256 equality:
/// `computed_hex == manifest_sha256 && computed_hex == sidecar_sha256`.
pub fn verify_triple_sha256(
    computed_hex: &str,
    manifest_sha256: &str,
    sidecar_sha256: &str,
) -> Result<()> {
    let computed = normalize_sha256_hex(computed_hex, "computed SHA-256")?;
    let manifest = normalize_sha256_hex(manifest_sha256, "manifest SHA-256")?;
    let sidecar = normalize_sha256_hex(sidecar_sha256, "sidecar SHA-256")?;

    if computed != manifest || computed != sidecar {
        anyhow::bail!(
            "triple SHA-256 verification failed (computed={computed}, manifest={manifest}, sidecar={sidecar})"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dirs::atomic_write_str;

    #[test]
    fn triple_sha256_accepts_exact_match_and_rejects_mismatches() {
        let path =
            std::env::temp_dir().join(format!("cm_core_sha256_test_{}.bin", std::process::id()));
        atomic_write_str(&path, "clash-macaron-release-payload").unwrap();

        let computed = compute_file_sha256_hex(&path).unwrap();
        let sidecar = parse_sha256_sidecar(&format!("{computed}  clash-macaron.apk\n")).unwrap();
        assert!(verify_triple_sha256(&computed, &computed.to_uppercase(), &sidecar).is_ok());

        let tampered = "0".repeat(64);
        assert!(verify_triple_sha256(&computed, &tampered, &sidecar).is_err());
        assert!(verify_triple_sha256(&computed, &computed, &tampered).is_err());
        assert!(verify_triple_sha256(&tampered, &computed, &computed).is_err());
        assert!(verify_triple_sha256(&computed, "not-hex", &sidecar).is_err());

        let _ = std::fs::remove_file(&path);
    }
}
