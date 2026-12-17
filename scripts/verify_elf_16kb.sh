#!/usr/bin/env bash
set -euo pipefail

# Verify that every shared object (.so) inside an Android APK has 16KB-compatible
# PT_LOAD ELF alignment (Align >= 16384 and a multiple of 16384, e.g. 0x4000,
# 0x10000, 0x200000) via llvm-readelf.

usage() {
    echo "Usage: $0 <path-to.apk> [path-to-llvm-readelf]" >&2
    exit 2
}

if [[ $# -lt 1 || $# -gt 2 ]]; then
    usage
fi

APK_PATH="$1"
READELF_BIN="${2:-}"

if [[ ! -f "$APK_PATH" ]]; then
    echo "ERROR: APK not found: $APK_PATH" >&2
    exit 1
fi

find_llvm_readelf() {
    if [[ -n "$READELF_BIN" ]]; then
        echo "$READELF_BIN"
        return 0
    fi
    if command -v llvm-readelf >/dev/null 2>&1; then
        command -v llvm-readelf
        return 0
    fi
    local candidates=()
    local ndk_root="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}"
    if [[ -n "$ndk_root" ]]; then
        candidates+=("$ndk_root"/toolchains/llvm/prebuilt/*/bin/llvm-readelf)
    fi
    if [[ -n "${ANDROID_HOME:-}" && -d "${ANDROID_HOME}/ndk" ]]; then
        candidates+=("${ANDROID_HOME}"/ndk/*/toolchains/llvm/prebuilt/*/bin/llvm-readelf)
    fi
    if [[ -n "${ANDROID_SDK_ROOT:-}" && -d "${ANDROID_SDK_ROOT}/ndk" ]]; then
        candidates+=("${ANDROID_SDK_ROOT}"/ndk/*/toolchains/llvm/prebuilt/*/bin/llvm-readelf)
    fi
    for bin in "${candidates[@]}"; do
        if [[ -x "$bin" ]]; then
            echo "$bin"
            return 0
        fi
    done
    if command -v readelf >/dev/null 2>&1; then
        command -v readelf
        return 0
    fi
    return 1
}

if ! READELF_BIN="$(find_llvm_readelf)"; then
    echo "ERROR: llvm-readelf (or readelf) not found in PATH or Android NDK" >&2
    exit 1
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Using readelf: $READELF_BIN"
echo "Inspecting APK: $APK_PATH"

unzip -qq -o "$APK_PATH" "lib/*/*.so" -d "$TMP_DIR" || true

mapfile -t SO_FILES < <(find "$TMP_DIR" -type f -name "*.so" | sort)

if [[ ${#SO_FILES[@]} -eq 0 ]]; then
    echo "ERROR: No native .so libraries found under lib/ in $APK_PATH" >&2
    exit 1
fi

FAILED=0

for so in "${SO_FILES[@]}"; do
    rel_path="${so#"$TMP_DIR"/}"
    load_lines="$("$READELF_BIN" -lW "$so" | awk '$1 == "LOAD" { print $NF }')"
    if [[ -z "$load_lines" ]]; then
        echo "FAIL: $rel_path has no PT_LOAD segments" >&2
        FAILED=1
        continue
    fi

    so_ok=1
    bad_aligns=()
    while IFS= read -r align; do
        if [[ "$align" =~ ^0[xX][0-9a-fA-F]+$ ]]; then
            align_dec=$(( align ))
        elif [[ "$align" =~ ^[0-9]+$ ]]; then
            align_dec=$(( 10#$align ))
        else
            so_ok=0
            bad_aligns+=("$align")
            continue
        fi
        if ! (( align_dec >= 16384 && align_dec % 16384 == 0 )); then
            so_ok=0
            bad_aligns+=("$align")
        fi
    done <<< "$load_lines"

    if [[ $so_ok -eq 1 ]]; then
        uniq_aligns="$(echo "$load_lines" | sort -u | tr '\n' ' ' | sed 's/ $//')"
        echo "PASS: $rel_path (PT_LOAD Align: $uniq_aligns)"
    else
        echo "FAIL: $rel_path has non-16KB PT_LOAD Align: ${bad_aligns[*]}" >&2
        FAILED=1
    fi

    undef_ndk_cpp="$("$READELF_BIN" --dyn-syms -W "$so" | awk '$7 == "UND" && $8 ~ /^_ZNSt6__ndk1/ { print $8 }' | head -n 5)"
    if [[ -n "$undef_ndk_cpp" ]]; then
        echo "FAIL: $rel_path has unresolved NDK libc++ symbols: $(echo "$undef_ndk_cpp" | tr '\n' ' ')" >&2
        FAILED=1
    fi
done

if [[ $FAILED -ne 0 ]]; then
    echo "ERROR: 16KB ELF alignment check FAILED" >&2
    exit 1
fi

echo "OK: All ${#SO_FILES[@]} native libraries satisfy 16KB ELF page alignment."
