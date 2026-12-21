<div align="center">
  <img src="images/macaron-logo.png" alt="Clash Macaron Android Logo" width="112" height="112" />

  <h1>Clash Macaron Android</h1>

  <p>
    Android proxy client built with Rust (Slint 1.19) and an isolated <code>:vpn</code> Mihomo core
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

## Preview

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/preview-android-en-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="images/preview-android-en-light.png" />
    <img src="images/preview-android-en-light.png" alt="Clash Macaron Android UI Preview" width="100%" />
  </picture>
</p>

Supports Light and Dark themes (system-following or manual) and Simplified Chinese, English, and Japanese localization.

---

## Features

| Area | Details |
| --- | --- |
| **Native Rust UI** | Built on Slint 1.19 (`android-activity` + Skia OpenGL ES), without WebView or Jetpack Compose |
| **CJK Font & System Fallback** | Ships a subsetted `MacaronSansCJK.ttf` (CI-verified 100% UI glyph coverage) and registers Android system `font_fallback.xml` / `fonts.xml` CJK and multi-script fallbacks so third-party app names and node names render without missing glyphs |
| **Region Code Tags** | Converts Unicode flag sequences (`🇭🇰`, `🇯🇵`, `🇺🇸`) in node names into `[HK]` / `[JP]` / `[US]` text badges |
| **Dual-Process Isolation** | Separates the reclaimable UI process from `:vpn`, which runs Go `c-shared` `libclash.so` (Mihomo v1.19.35 + `sing-tun` gVisor, MTU `1500`, `GOMEMLIMIT=36 MiB`, `GOGC=20`, `75% RLIMIT_NOFILE` guard) |
| **Private UDS IPC** | Communicates over `noBackupFilesDir/ipc/mihomo.sock` (`0700` dir, `0600` socket) authenticated with a per-session 256-bit CSPRNG Bearer token; TCP `:9090` is never opened |
| **Proxy Controls & Latency Tests** | Supports **True URL (default — measures real web latency through Mihomo, defaults to Google `generate_204` with custom URL input and Cloudflare / Apple presets)**, **TCPing**, and **Ping** (unprivileged async `SOCK_DGRAM` ICMP/ICMPv6) with `4 / 8 / 16 / 32` concurrency; each proxy group header includes a one-tap Locate Current Node button; supports offline probing and persisted delay/selection cache (30-min TTL) |
| **Offline Route Preview** | Test any domain/IP + port + TCP/UDP against active rules before starting the VPN to inspect matched rules and proxy-group chains |
| **Bundled GeoData** | Packages SHA-256 verified `geoip.metadb`, `GeoIP.dat`, and `GeoSite.dat` inside APK assets, seeds system upstream DNS before core startup, and handles local mixed-port conflicts automatically |
| **Live-Speed Notification** | Persistent notification displays real-time up/down speed and provides quick **Rule / Global / Direct** mode switches and Disconnect |
| **Profile Import & Interop** | Supports `clash://` / `mihomo://` deep links (rejecting `install-plugin` and non-`http(s)` URLs), clipboard paste, Android SAF local YAML picker, Base64/URI subscription parsing, and YAML compatibility with [Clash Macaron Desktop](https://github.com/nix18/clash-macaron) |
| **Per-App Proxy & Persistence** | All / Allowlist / Disallowlist modes with one-tap presets (always excludes itself to prevent loops), configurable Allow Apps to Bypass VPN (default off so Google Play / FCM push stays inside the VPN tunnel), optional Hide-from-Recents while connected, Battery Optimization status & Always-On VPN shortcut, Quick Settings Tile, and opt-in Boot Auto-Start |
| **In-App Updater** | Configurable auto-check interval (`6 / 12 (default) / 24` hours or Never) plus manual GitHub Releases check, system notification for new releases with Ignore This Version, streaming download, `SHA256SUMS.txt` verification, and in-place `FileProvider` APK install with a persistent release signing key |
| **Android 15+ 16KB ELF** | Links both `libclash_macaron.so` and `libclash.so` with `-Wl,-z,max-page-size=16384`, verified via `llvm-readelf` in CI |

---

## Dual-Process Architecture

<p align="center">
  <img src="images/architecture-diagram.svg" alt="Clash Macaron Android Dual-Process Architecture" width="100%" />
</p>

### Implementation Notes
- **TUN FD Ownership**: `ClashVpnService` transfers ownership via `pfd.detachFd()` to Go `nativeStartTun`; Kotlin never closes the detached descriptor again, avoiding `android_fdsan` crashes.
- **Foreground/Background Memory Management**: When backgrounded, the UI process pauses telemetry polling, clears inactive list models and `MMDB_CACHE`, and calls Bionic `mallopt(M_PURGE_ALL / M_PURGE)` to return idle allocator pages. Full `/connections` and `/cm-logs` polling only runs while the Diagnostics overlay is open (Home uses lightweight `/cm-stats`). The `:vpn` process runs `runtime.GC(); debug.FreeOSMemory()` shortly after startup and hosts `BootReceiver`, `VpnKeepAliveReceiver`, and `ClashTileService` to avoid waking the UI process in the background.
- **Coalesced Delay Updates**: Batch latency probe updates are coalesced every `200ms` to avoid UI jank on large node lists.
- **Atomic Config Writes**: YAML configs write via temp file + `fsync` + atomic `rename`, backing up corrupted files to `.bak.<timestamp>` before recovery.

---

## Permissions & Privacy

Clash Macaron Android includes no analytics SDKs, ads, or telemetry uploads, and sets `android:allowBackup="false"` so subscription URLs and credentials are excluded from cloud backup.

| Permission | Purpose | Notes |
| --- | --- | --- |
| `INTERNET` / `ACCESS_NETWORK_STATE` | Proxy traffic, subscription fetches, and upstream DNS tracking | Required |
| `BIND_VPN_SERVICE` | Creates the Android `VpnService` TUN interface | Active only after user taps Connect and approves Android VPN consent |
| `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_SPECIAL_USE` | Keeps `:vpn` running on Android 14+ with a status notification | Active only while VPN is connected |
| `POST_NOTIFICATIONS` | Displays live speed notification and quick actions on Android 13+ | Optional; VPN works if denied |
| `QUERY_ALL_PACKAGES` | Lists installed apps in **Settings → Per-App Proxy** | Local only; never uploaded |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | Prompts to exempt the app from battery restrictions | Requested only when tapped in Settings |
| `RECEIVE_BOOT_COMPLETED` | Restores VPN on reboot via `BootReceiver` | Disabled by default; enabled only if toggled on in Settings |

### GrapheneOS / Hardened Android Note
- Mihomo is packaged as a standard APK native library (`libclash.so`) and is never extracted or executed from writable storage (compatible with W^X and `noexec`).
- If strict *Exploit Protection* on GrapheneOS flags Go runtime or GLES memory mappings, check **Dynamic code loading via memory (DCL)** or **Enable native code debugging** under `Settings → Apps → Clash Macaron → Exploit protection`.

---

## CI Verification

Every PR and release runs three automated stages:

1. **Host Checks**: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `python3 scripts/subset_font.py --verify-coverage`, Go `go test ./...`, and `arm64-v8a` / `x86_64` `cargo ndk` cross-compilation.
2. **16KB ELF Alignment Check**: `scripts/verify_elf_16kb.sh` unpacks every `lib/*/*.so` in the APK and verifies all `PT_LOAD` segments align to `0x4000` or `0x10000` via `llvm-readelf -lW`.
3. **Android API 34 KVM Emulator E2E Test (`scripts/ci_walkthrough.py`)**: Drives all tabs and theme switches via `adb shell input tap`, imports a test profile over `clash://`, establishes the VPN tunnel, verifies both UI and `:vpn` processes are alive, asserts TCP `:9090` is closed, verifies a live HTTP request through `127.0.0.1:7890`, checks `:vpn` `Total PSS < 110 MB`, tests background/relaunch persistence, and scans logcat for zero app-scoped crashes or JNI/fdsan errors.

---

## Building Locally

### Prerequisites
- **Rust** `stable` (`aarch64-linux-android` & `x86_64-linux-android` targets) + [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Go** `1.23+`
- **JDK** `17` & **Gradle** `8.11.1`
- **Android SDK** (API 35) & **Android NDK** `30.0.16248370`
- **Python 3** (`fonttools` for font subsetting; `Pillow` for emulator tests)

### Build Steps (`arm64-v8a`)

```bash
# 1. Run host Rust tests & font coverage check
(cd rust && cargo test --workspace)
python3 scripts/subset_font.py --verify-coverage

# 2. Build Go Mihomo c-shared library (libclash.so, 16KB aligned)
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

# 4. Assemble APK & check 16KB ELF alignment
(cd android && gradle assembleRelease -PabiFilter=arm64-v8a)
bash scripts/verify_elf_16kb.sh android/app/build/outputs/apk/release/app-release-unsigned.apk
```

### Run Emulator E2E Test Locally

```bash
python3 scripts/ci_walkthrough.py \
  --apk android/app/build/outputs/apk/debug/app-debug.apk \
  --out ci-artifacts
```

---

## License & Credits

- Source code: [GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)
- UI framework: [Slint](https://slint.dev/)
- Proxy core: [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo) (GPL-3.0)
- Bundled font `MacaronSansCJK.ttf` is subsetted from [Noto Sans SC](https://fonts.google.com/noto/specimen/Noto+Sans+SC) (SIL OFL-1.1)
