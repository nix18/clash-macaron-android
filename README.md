<div align="center">
  <img src="images/macaron-logo.png" alt="Clash Macaron Android Logo" width="112" height="112" />

  <h1>Clash Macaron Android</h1>

  <p>
    基于 Rust（Slint 1.19）与独立 <code>:vpn</code> Mihomo 内核的 Android 代理客户端
  </p>

  <p>
    <a href="README.md"><strong>简体中文</strong></a> ·
    <a href="README_EN.md">English</a> ·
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

## 界面预览

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/preview-android-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="images/preview-android-light.png" />
    <img src="images/preview-android-light.png" alt="Clash Macaron Android 界面预览" width="100%" />
  </picture>
</p>

支持浅色 / 深色双主题（可跟随系统或手动切换）及简体中文、English、日本語三语界面。

---

## 主要功能

| 模块 | 说明 |
| --- | --- |
| **原生 Rust UI** | 使用 Slint 1.19（`android-activity` + Skia OpenGL ES）渲染，无 WebView，不依赖 Compose |
| **字体与系统回退** | 内置按 UI 字符集裁剪的 `MacaronSansCJK.ttf`（CI 校验 100% 覆盖），并自动注册 Android 系统 `font_fallback.xml` / `fonts.xml` 中日韩与多语种回退字体，保证第三方应用名与节点名完整显示 |
| **地区代码转换** | 将节点名称中的 Unicode 国旗序列（如 `🇭🇰`、`🇯🇵`、`🇺🇸`）转换为 `[HK]` / `[JP]` / `[US]` 文本标签 |
| **双进程隔离与低内存** | 主 UI 进程与 `:vpn` 内核进程分离，后台自动清理非活跃模型并归还空闲堆；`:vpn` 运行 Go `c-shared` `libclash.so`（Mihomo v1.19.35 + `sing-tun` gVisor，MTU `1500`，`GOMEMLIMIT=36 MiB`，`GOGC=20`） |
| **私有 UDS IPC** | 通过 `noBackupFilesDir/ipc/mihomo.sock`（目录 `0700`、socket `0600`）进行进程间通信，校验每会话随机生成的 256-bit Bearer Token，不开放本地 TCP `:9090` |
| **节点管理与并发测速** | 支持 **真连接（默认，经内核访问网页测真实时延，默认 Google `generate_204`，支持自定义 URL 与 Cloudflare / Apple 预设）**、**TCPing**、**Ping（非特权 ICMP）** 三种方式及 `4 / 8 / 16 / 32` 并发度设置；每个策略组提供一键定位当前所选节点按钮；未连接 VPN 时也可测速，延迟与所选节点本地持久化（30 分钟 TTL） |
| **离线路由推演** | 无需启动 VPN 即可输入 `域名/IP + 端口 + TCP/UDP`，查看命中的分流规则与完整策略组跳转链 |
| **内置 GeoData** | APK 内置经 SHA-256 校验的 `geoip.metadb`、`GeoIP.dat` 与 `GeoSite.dat`，启动前注入系统上游 DNS 并自动规避本地端口冲突 |
| **通知栏实速与快捷切换** | 状态栏常驻通知显示实时上下行速率与当前节点，支持直接切换 **规则 / 全局 / 直连** 与断开连接 |
| **多方式配置导入** | 支持 `clash://` / `mihomo://` 深度链接（拒绝 `install-plugin` 与非 `http(s)` 地址）、剪贴板粘贴、Android SAF 本地 YAML 选择及 Base64 / 节点 URI 自动解析，YAML 字段与桌面版 [Clash Macaron](https://github.com/nix18/clash-macaron) 兼容 |
| **分应用与后台保活** | 支持分应用代理（全部 / 仅代理选中 / 绕过选中，含一键预设且自动排除自身防回环）、可配置的「允许应用绕过 VPN」（默认关闭，确保 Google Play / FCM 推送走 VPN 隧道）、连接期间自动隐藏最近任务卡片、电池优化白名单与系统始终开启 VPN 跳转、快捷设置磁贴与可选开机自启 |
| **应用内更新** | 支持每 `6 / 12（默认）/ 24` 小时自动检查更新（可选永不检查）或手动检查 GitHub Releases，发现新版本时弹出系统通知并支持忽略当前版本；下载后校验 `SHA256SUMS.txt` 并调用 `FileProvider` 覆盖安装（使用固定发布密钥签名） |
| **Android 15+ 16KB 页对齐** | `libclash_macaron.so` 与 `libclash.so` 均启用 `-Wl,-z,max-page-size=16384`，构建后通过 `llvm-readelf` 校验 |

---

## 双进程架构

<p align="center">
  <img src="images/architecture-diagram.svg" alt="Clash Macaron Android 双进程架构图" width="100%" />
</p>

### 关键实现细节
- **TUN 文件描述符移交**：`ClashVpnService` 通过 `pfd.detachFd()` 将 TUN fd 所有权移交给 Go `nativeStartTun`，Kotlin 侧不重复关闭，避免触发 `android_fdsan` 崩溃。
- **前后台资源回收**：主界面退至后台后暂停遥测轮询、清理非活跃列表模型与 `MMDB_CACHE`，并调用 Bionic `mallopt(M_PURGE_ALL / M_PURGE)` 归还空闲堆；仅在打开诊断页时按需拉取完整连接与日志列表（常规状态使用轻量 `/cm-stats` 接口）。`:vpn` 进程在启动解析完成后主动触发 `runtime.GC(); debug.FreeOSMemory()`，并将 `BootReceiver`、`VpnKeepAliveReceiver` 与 `ClashTileService` 留在 `:vpn` 进程内以减少后台唤醒主进程。
- **测速更新节流**：批量测速结果每 `200ms` 合并刷新一次 UI，减少高并发测速时的界面重绘开销。
- **原子配置写入**：配置文件采用同目录临时文件 + `fsync` + `rename` 写入，遇到损坏 YAML 时备份为 `.bak.<timestamp>` 后恢复默认配置。

---

## 权限与隐私

本应用不含统计分析 SDK、广告或第三方遥测，且设置了 `android:allowBackup="false"`，避免订阅链接与密钥被系统云备份同步。

| 权限 | 用途 | 说明 |
| --- | --- | --- |
| `INTERNET` / `ACCESS_NETWORK_STATE` | 代理转发、订阅拉取及监听上游 DNS 变化 | 基础必需 |
| `BIND_VPN_SERVICE` | 通过 Android `VpnService` 建立 TUN 隧道 | 仅在用户点击连接并授权系统 VPN 弹窗后启用 |
| `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_SPECIAL_USE` | 维持 `:vpn` 前台服务与状态通知 | 仅在 VPN 连接期间激活 |
| `POST_NOTIFICATIONS` | Android 13+ 显示常驻速率通知与快捷操作 | 可选，拒绝不影响代理连接 |
| `QUERY_ALL_PACKAGES` | 在「设置 → 分应用代理」列出已安装应用 | 仅在本地读取，不上传任何数据 |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | 引导将应用加入系统电池优化白名单，减少后台断连 | 仅在用户主动点击设置内授权按钮时请求 |
| `RECEIVE_BOOT_COMPLETED` | 配合 `BootReceiver` 实现重启后自动连接 | 默认禁用，仅在用户开启设置开关后启用 |

### GrapheneOS / 安全加固系统说明
- Mihomo 内核以标准原生共享库 `libclash.so` 打包在 APK 中，不向可写目录释放或执行外部二进制文件，符合 W^X 与 `noexec` 限制。
- 若在 GrapheneOS 上启用严格的 *Exploit Protection* 时遇到 Go 运行时或 GLES 驱动内存映射拦截，可在 `设置 → 应用 → Clash Macaron → Exploit protection` 中按需检查 **Dynamic code loading via memory (DCL)** 或 **Enable native code debugging** 选项。

---

## 自动化测试与验证

每次 PR 与发版均运行三阶段 CI 检查：

1. **主机侧检查**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`python3 scripts/subset_font.py --verify-coverage`、Go `go test ./...`，以及 `arm64-v8a` / `x86_64` 双架构 `cargo ndk` 交叉编译。
2. **16KB ELF 对齐检查**：`scripts/verify_elf_16kb.sh` 解包 APK 内全部 `.so`，通过 `llvm-readelf -lW` 校验每个 `PT_LOAD` 段对齐为 `0x4000` 或 `0x10000`。
3. **Android API 34 KVM 模拟器端到端测试（`scripts/ci_walkthrough.py`）**：通过 `adb shell input tap` 遍历全部底栏标签与亮暗切换并校验截图；通过真实 `clash://` 深度链接导入测试配置并建立 VPN，验证主进程与 `:vpn` 存活、TCP `:9090` 未监听、经 `127.0.0.1:7890` 完成真实 HTTP 代理请求、`:vpn` PSS `< 110 MB`、退后台重入状态保持及完整 logcat 零致命异常。

---

## 本地构建

### 环境要求
- **Rust** `stable`（需添加 `aarch64-linux-android` 与 `x86_64-linux-android` target）+ [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Go** `1.23+`
- **JDK** `17` & **Gradle** `8.11.1`
- **Android SDK**（API 35）& **Android NDK** `30.0.16248370`
- **Python 3**（字体裁剪需 `fonttools`，模拟器测试需 `Pillow`）

### 编译步骤（`arm64-v8a`）

```bash
# 1. 运行 Rust 测试与字体覆盖检查
cd rust && cargo test --workspace && cd ..
python3 scripts/subset_font.py --verify-coverage

# 2. 编译 Go Mihomo c-shared 内核 (libclash.so, 16KB 对齐)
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

# 3. 编译 Rust Slint UI 与 JNI 库 (libclash_macaron.so)
(
  cd rust
  cargo ndk -t arm64-v8a --platform 26 \
    -o ../android/app/src/main/jniLibs \
    build -p cm-android --release
)

# 4. 打包 APK 并校验 16KB ELF 对齐
(
  cd android
  gradle assembleRelease -PabiFilter=arm64-v8a
)
bash scripts/verify_elf_16kb.sh android/app/build/outputs/apk/release/app-release-unsigned.apk
```

### 运行模拟器端到端测试
连接 API 34 `x86_64` Android 模拟器并编好 `x86_64` debug APK 后运行：

```bash
python3 scripts/ci_walkthrough.py \
  --apk android/app/build/outputs/apk/debug/app-debug.apk \
  --out ci-artifacts
```

---

## 开源许可与致谢

- 源码协议：[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)
- UI 框架：[Slint](https://slint.dev/)
- 代理内核：[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)（GPL-3.0）
- 内置字体 `MacaronSansCJK.ttf` 裁剪自 [Noto Sans SC](https://fonts.google.com/noto/specimen/Noto+Sans+SC)（SIL OFL-1.1）
