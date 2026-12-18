<div align="center">
  <img src="images/macaron-logo.png" alt="Clash Macaron Android Logo" width="112" height="112" />

  <h1>Clash Macaron Android</h1>

  <p>
    <strong>Pure-Rust (Slint 1.19) + Isolated <code>:vpn</code> Mihomo Core · Eye-Friendly Soft Macaron Android Proxy Client</strong>
  </p>

  <p>
    <a href="README.md">简体中文</a> ·
    <a href="README_EN.md"><strong>English</strong></a> ·
    <a href="README_JA.md">日本語</a>
  </p>

  <p>
    <a href="https://github.com/nix18/clash-macaron-android/actions/workflows/ci.yml">
      <img src="https://github.com/nix18/clash-macaron-android/actions/workflows/ci.yml/badge.svg" alt="CI" />
    </a>
    <a href="https://github.com/nix18/clash-macaron-android/releases">
      <img src="https://img.shields.io/github/v/release/nix18/clash-macaron-android?color=7668A6&amp;label=Release" alt="Release" />
    </a>
    <img src="https://img.shields.io/badge/Android-8.0%2B%20(API%2026--35)-62AE92" alt="Android API 26-35" />
    <img src="https://img.shields.io/badge/16KB%20ELF-Verified-3B658E" alt="16KB ELF Verified" />
    <a href="LICENSE">
      <img src="https://img.shields.io/badge/License-GPL--3.0-E39D78" alt="GPL-3.0 License" />
    </a>
  </p>
</div>

---

## Preview (Adaptive Light &amp; Dark Themes)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/preview-android-en-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="images/preview-android-en-light.png" />
    <img src="images/preview-android-en-light.png" alt="Clash Macaron Android Real UI Preview" width="100%" />
  </picture>
</p>

> **Soft Macaron 60-30-10 Design System**: **Vanilla Oat Patisserie (`#F7F3EC`)** Light mode eliminates harsh `#FFFFFF` glare, while **Midnight Cocoa (`#1F1C22`)** Dark mode pairs warm muted plum surfaces with pastel inks. Every primary/secondary text pair and all 5 semantic Macaron badges are unit-tested for WCAG AA/AAA contrast.

---

## Highlights

| Capability | Engineering Implementation |
| --- | --- |
| **Pure-Rust Mobile UI** | Built with **Slint 1.19** (`android-activity` + Skia OpenGL ES hardware renderer) — zero WebView, zero Electron, zero heavy JVM UI framework overhead |
| **Bundled SIL-OFL CJK Font** | Ships deterministic subsetted `MacaronSansCJK.ttf` (instantiated from Noto Sans SC) with a CI gate asserting 100% UI glyph coverage across OEMs |
| **Zero-Tofu Region Badges** | UTF-8-safe Regional Indicator transliteration turns flag emojis (`🇭🇰`, `🇯🇵`, `🇺🇸`) into crisp Soft Macaron `[HK]` / `[JP]` / `[US]` badges |
| **Dual-Process Isolation** | Reclaimable main UI process separated from a dedicated `:vpn` process running Go `c-shared` `libclash.so` (Mihomo v1.19.35 + `sing-tun` gVisor) capped at `GOMEMLIMIT=48 MiB`, `GOGC=25`, and `75% RLIMIT_NOFILE` |
| **Zero-TCP Private IPC** | Served by a Go UDS authenticating gateway at `noBackupFilesDir/ipc/mihomo.sock` (`0700` private dir + `0600` pre-serve permissions) enforcing constant-time **256-bit OS-CSPRNG Bearer token** verification per session — TCP `:9090` is never opened |
| **Offline Route Preview** | Test any domain/IP + port + TCP/UDP against active rules before starting the VPN using a pure-Rust NFA matcher and proxy-group chain resolver |
| **Bundled Offline GeoData & Instant Boot** | Ships SHA-256 verified `geoip.metadb`, `GeoIP.dat`, and `GeoSite.dat` inside APK assets with pre-core Android DNS seeding and automatic port fallback (`< 300ms` real-device cold start on Wi-Fi or cellular) |
| **Live-Speed Notification & Mode Switch** | Persistent status bar notification displays real-time upload/download throughput and provides one-tap **Rule / Global / Direct** switching plus Disconnect |
| **Offline Latency Probing & Persistent Cache** | Probe proxy latencies even while disconnected; selected nodes and latency results persist atomically (`delay_cache.yaml`, 30-min TTL) across reconnects, mode switches, and restarts |
| **Flexible Profile Import** | Supports `clash://` &amp; `mihomo://` deep links (rejecting `install-plugin` and non-`http(s)` targets), multi-strategy subscription fetching (Clash YAML / Base64 / share URIs), clipboard paste, Android SAF YAML file picker, and lossless desktop-compatible storage |
| **Per-App Presets & Anti-Kill Persistence** | Per-App Proxy (All / Allowlist / Disallowlist with one-tap Smart Proxy & Bypass CN presets and automatic self-exclusion), auto Hide-from-Recents while connected (shields against OEM Clear-All killers), Battery Optimization badge, Always-On VPN shortcut, Quick Settings Tile, and opt-in Boot Auto-Start |
| **In-App Auto & Manual Updater** | Built-in GitHub Releases checker with streaming download, `SHA256SUMS.txt` verification, and `FileProvider` in-place APK installation signed by a permanent release key |
| **Unified Desktop Ecosystem** | Shares unified brand icon, Soft Macaron 60-30-10 palette, and lossless YAML compatibility with [Clash Macaron Desktop](https://github.com/nix18/clash-macaron) |
| **Android 15+ 16KB ELF Ready** | Both `libclash_macaron.so` and `libclash.so` are linked with `-Wl,-z,max-page-size=16384` and verified via `llvm-readelf` in CI |

---

## Dual-Process Architecture

<p align="center">
  <img src="images/architecture-diagram.svg" alt="Clash Macaron Android Dual-Process Architecture" width="100%" />
</p>

### Hardened Reliability Contracts
- **`android_fdsan` Compliance**: `ClashVpnService` transfers sole TUN file-descriptor ownership to Go via `pfd.detachFd()` and never double-closes it; on startup failure, Go closes the detached fd exactly once.
- **Background UI Hibernation**: `ClashActivity.onPause()` signals `nativeOnLifecyclePause(true)` to pause the 1 Hz telemetry loop while backgrounded, preserving battery and letting Android reclaim the UI cleanly without interrupting `:vpn`.
- **Coalesced Delay Streaming**: Latency probes run under `Semaphore(8)` and coalesce updates every `200ms` to avoid UI jank on large subscriptions.
- **Crash-Safe Atomic Persistence**: YAML configs are written via sibling temp file + `fsync` + atomic `rename`, automatically backing up corrupted files to `.bak.<timestamp>` before recovery.

---

## Android Permissions &amp; Privacy

Clash Macaron Android contains **zero analytics SDKs, zero ads, and zero telemetry uploads**, and sets `android:allowBackup="false"` so subscription URLs and secrets never leave the device via cloud backup.

| Permission | Purpose | Scope &amp; Control |
| --- | --- | --- |
| `INTERNET` / `ACCESS_NETWORK_STATE` | Outbound proxy connections, subscription downloads, and upstream DNS change tracking | Core requirement |
| `BIND_VPN_SERVICE` (system-protected) | Establishes the device-wide `VpnService` TUN interface | Activated only after explicit user action and Android VPN consent |
| `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_SPECIAL_USE` | Keeps `:vpn` running reliably on Android 14+ with a low-priority status notification | Active only while VPN is connected |
| `POST_NOTIFICATIONS` | Displays the ongoing connection notification and one-tap Stop action on Android 13+ | Optional; VPN still functions if denied |
| `QUERY_ALL_PACKAGES` | Populates the local **Settings → Per-App Proxy** application picker | **Strictly on-device; installed package lists are never transmitted** |
| `RECEIVE_BOOT_COMPLETED` | Enables `BootReceiver` to restore VPN after device reboot | **Disabled by default in manifest**; enabled only when toggled on by the user |

### GrapheneOS &amp; Hardened Android FAQ (Memory DCL)
- **No External Binary Execution**: Mihomo is embedded as a standard APK-packaged shared library (`libclash.so`), never unpacked or `exec()`'d from writable app storage — respecting Android W^X and `noexec` policies.
- **GrapheneOS Note**: Clash Macaron neither downloads nor executes dynamic code at runtime. If strict per-app *Exploit Protection* flags Go's runtime memory mappings or OEM GLES shaders on GrapheneOS, review `Settings → Apps → Clash Macaron → Exploit protection` (specifically **Dynamic code loading via memory (DCL)** or **Enable native code debugging**).

---

## 3-Tier Zero-Cheat CI &amp; Emulator Verification

Every pull request and release tag passes three independent automated gates:

1. **Tier 1 — Host Rust, Headless Slint UI &amp; Font Coverage**
   - `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
   - Covers `cm-types` WCAG &amp; lossless config tests, `cm-core` offline route preview &amp; Bearer IPC tests, `cm-ui` `i-slint-backend-testing` walkthrough, and `cm-android` bridge unit tests
   - `python3 scripts/subset_font.py --verify-coverage` verifies 100% glyph coverage
   - Verifies Android `cargo ndk` cross-compilation on both `arm64-v8a` &amp; `x86_64` (default release and `ci-walkthrough` features) plus Go UDS authenticating gateway unit tests (`go test ./...`)
2. **Tier 2 — 16KB ELF Alignment Verification**
   - `scripts/verify_elf_16kb.sh` unpacks every `lib/*/*.so` inside the APK and asserts every `PT_LOAD` segment has `Align == 0x4000` or `0x10000` via `llvm-readelf -lW`
3. **Tier 3 — Real Android API 34 x86_64 KVM Emulator Walkthrough (`scripts/ci_walkthrough.py`)**
   - **Real Touch &amp; Visual Assertions**: Uses a debug-only, strictly read-only geometry probe solely to read live widget coordinates, then sends real `adb shell input tap` events across all 4 tabs and Light/Dark toggles, asserting non-black rendering, Vanilla Oat &amp; Midnight Cocoa palette pixels, zero element clipping, and `> 4%` visual diff between screens
   - **Real Deep Link, `:vpn` Tunnel &amp; Proxy Loopback**: Fires a live `clash://install-config?...` intent, taps Connect + the real Android VPN consent dialog, verifies both main and `:vpn` processes exist, verifies TCP `:9090` is NOT listening, sends a real HTTP request through Mihomo's `127.0.0.1:7890` mixed proxy expecting `200 OK (CLASH_MACARON_PROXY_OK)`, checks `:vpn` `Total PSS < 110 MB`, tests Home/relaunch persistence, and disconnects cleanly
   - **Hard Crash/ANR/Panic/FDSAN Logcat Gate**: Fails immediately on any app-scoped `FATAL EXCEPTION`, `Fatal signal`, `ANR in`, `panicked at`, `SIGSEGV`, `SIGABRT`, `fdsan`, `JNI DETECTED ERROR`, `JNI ERROR`, or `SecurityException`

---

## Building Locally

### Prerequisites
- **Rust** `stable` with `aarch64-linux-android` &amp; `x86_64-linux-android` targets + [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Go** `1.23+`
- **JDK** `17` &amp; **Gradle** `8.11.1`
- **Android SDK** (API 35) &amp; **Android NDK** `30.0.16248370`
- **Python 3** (`fonttools` for font subsetting; `Pillow` for emulator walkthrough)

### Build Commands (`arm64-v8a`)

```bash
# 1. Run host Rust tests & font coverage check
(cd rust && cargo test --workspace)
python3 scripts/subset_font.py --verify-coverage

# 2. Build Go Mihomo c-shared library (libclash.so, 16KB page-aligned)
export NDK="$ANDROID_HOME/ndk/30.0.16248370"
mkdir -p android/app/src/main/jniLibs/arm64-v8a
(
  cd core-go
  go mod tidy
  go test ./...
  CC="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang" \
  CGO_ENABLED=1 GOOS=android GOARCH=arm64 \
  CGO_LDFLAGS="-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384" \
  go build -buildmode=c-shared -tags "with_gvisor,cmfa" -trimpath \
    -ldflags="-s -w -X github.com/metacubex/mihomo/constant.Version=v1.19.35" \
    -o ../android/app/src/main/jniLibs/arm64-v8a/libclash.so .
  rm -f ../android/app/src/main/jniLibs/arm64-v8a/libclash.h
)

# 3. Build Rust Slint UI & JNI library (libclash_macaron.so)
(
  cd rust
  cargo ndk -t arm64-v8a --platform 26 \
    -o ../android/app/src/main/jniLibs \
    build -p cm-android --release
)

# 4. Assemble APK & verify 16KB ELF alignment
(cd android && gradle assembleRelease -PabiFilter=arm64-v8a)
bash scripts/verify_elf_16kb.sh android/app/build/outputs/apk/release/app-release-unsigned.apk
```

### Run the Emulator Walkthrough Locally

```bash
python3 scripts/ci_walkthrough.py \
  --apk android/app/build/outputs/apk/debug/app-debug.apk \
  --out ci-artifacts
```

---

## License &amp; Attributions

- Source code is licensed under **[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)**.
- UI powered by **[Slint](https://slint.dev/)** (GPLv3-compatible open-source license).
- Proxy core powered by **[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)** (GPL-3.0).
- Bundled font `MacaronSansCJK.ttf` is subsetted from Google **[Noto Sans SC](https://fonts.google.com/noto/specimen/Noto+Sans+SC)** under the **SIL Open Font License 1.1 (OFL-1.1)**.
