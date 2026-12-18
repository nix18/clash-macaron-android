#!/usr/bin/env bash
set -euo pipefail

# Reproducibly downloads and SHA-256 verifies MetaCubeX GeoIP & GeoSite databases
# into android/app/src/main/assets/geodata/ so Clash Macaron Android boots offline
# on first launch without hanging on GitHub downloads in mainland China.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${REPO_ROOT}/android/app/src/main/assets/geodata"
BASE_URL="https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest"

mkdir -p "${OUT_DIR}"

fetch_and_verify() {
  local remote_name="$1"
  local local_name="$2"
  local target="${OUT_DIR}/${local_name}"
  local tmp_file="${OUT_DIR}/.${local_name}.tmp"
  local tmp_sum="${OUT_DIR}/.${local_name}.sha256"

  echo "[fetch_geodata] Downloading ${remote_name} -> ${local_name} ..."
  curl -fsSL --retry 4 --retry-delay 2 --connect-timeout 20 --max-time 180 \
    "${BASE_URL}/${remote_name}" -o "${tmp_file}"
  curl -fsSL --retry 4 --retry-delay 2 --connect-timeout 20 --max-time 60 \
    "${BASE_URL}/${remote_name}.sha256sum" -o "${tmp_sum}"

  local expected actual
  expected="$(awk '{print tolower($1)}' "${tmp_sum}" | head -n 1)"
  actual="$(sha256sum "${tmp_file}" | awk '{print tolower($1)}')"

  if [[ -z "${expected}" || "${expected}" != "${actual}" ]]; then
    echo "[fetch_geodata] ERROR: SHA-256 mismatch for ${remote_name}: expected=${expected} actual=${actual}" >&2
    rm -f "${tmp_file}" "${tmp_sum}"
    exit 1
  fi

  mv -f "${tmp_file}" "${target}"
  rm -f "${tmp_sum}"
  echo "[fetch_geodata] OK ${local_name} ($(wc -c < "${target}") bytes, sha256=${actual})"
}

fetch_and_verify "geoip.metadb" "geoip.metadb"
fetch_and_verify "geosite.dat" "GeoSite.dat"
fetch_and_verify "geoip-lite.dat" "GeoIP.dat"
