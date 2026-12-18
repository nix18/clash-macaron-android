<div align="center">
  <img src="images/macaron-logo.png" alt="Clash Macaron Android Logo" width="112" height="112" />

  <h1>Clash Macaron Android</h1>

  <p>
    <strong>纯 Rust（Slint 1.19）+ 隔离 <code>:vpn</code> Mihomo 内核 · 温柔护眼软马卡龙系 Android 代理客户端</strong>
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

## 界面预览（自动适配亮暗主题）

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/preview-android-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="images/preview-android-light.png" />
    <img src="images/preview-android-light.png" alt="Clash Macaron Android 真实界面预览" width="100%" />
  </picture>
</p>

> **Soft Macaron 60-30-10 配色体系**：浅色采用 **燕麦奶霜（Vanilla Oat Patisserie `#F7F3EC`）**，杜绝刺眼纯白 `#FFFFFF`；深色采用 **午夜可可（Midnight Cocoa `#1F1C22`）**，所有主/次文本与 5 种语义马卡龙徽章均通过单元级 WCAG AA / AAA 对比度验证。

---

## 核心特性

| 维度 | 实现细节 |
| --- | --- |
| **纯 Rust 移动端 UI** | 基于 **Slint 1.19**（`android-activity` + Skia OpenGL ES 硬件渲染），零 WebView、零 Electron、零沉重 Compose 运行时 |
| **内置 SIL-OFL 中日英字体** | 内嵌确定性裁剪静态字体 `MacaronSansCJK.ttf`（源于 Noto Sans SC），CI 强制校验 100% 字形覆盖，彻底告别各 OEM 机型豆腐块 |
| **地区代码徽章（零国旗乱码）** | 自动将节点名称中的 Unicode 国旗序列（如 `🇭🇰`、`🇯🇵`、`🇺🇸`）安全转换为 `[HK]` / `[JP]` / `[US]` 柔和马卡龙徽章 |
| **双进程隔离与低内存** | 主 UI 进程后台可随时被系统回收；独立 `:vpn` 进程运行 Go `c-shared` `libclash.so`（Mihomo v1.19.35 + `sing-tun` gVisor），内置 `GOMEMLIMIT=48 MiB`、`GOGC=25` 与 `75% RLIMIT_NOFILE` 句柄护栏 |
| **零 TCP 暴露私有 IPC** | 由 Go UDS 鉴权网关在 `noBackupFilesDir/ipc/mihomo.sock`（`0700` 私有目录 + 服务启动前即锁定 `0600` 权限）提供服务，强制校验每次会话轮换的 **恒定时间比对 256-bit CSPRNG Bearer Token**，彻底关闭 TCP `:9090` |
| **离线路由推演（Route Preview）** | 无需启动 VPN 即可输入 `域名/IP + 端口 + TCP/UDP`，使用纯 Rust NFA 规则引擎实时预览命中规则与完整策略组跳转链 |
| **内置离线 GeoData 与瞬时冷启动** | APK 内置 SHA-256 校验的 `geoip.metadb` / `GeoIP.dat` / `GeoSite.dat`，启动前自动注入 Android 上游 DNS 与端口冲突避让，Wi-Fi / 流量首启秒连（实机冷启动 `< 300ms`） |
| **状态栏实速与一键切模式** | 常驻通知栏实时展示上下行速率、当前节点与快捷按钮，支持在通知栏直接一键切换 **规则 / 全局 / 直连** 与断开 VPN |
| **持久化延迟缓存与无连接测速** | 未连接 VPN 时即可直接测速；节点延迟与选中状态原子持久化（30 分钟缓存 TTL），重开 App、启停 VPN 或切换模式均不丢失 |
| **配置导入与兼容** | 支持 `clash://` / `mihomo://` 深度链接（严格拒绝 `install-plugin` 与非 `http(s)` URL）、剪贴板一键粘贴、Android SAF 本地 YAML 选择、多策略订阅拉取（自动兼容 Clash / Base64 / 节点 URI），以及无损保留未知字段的桌面端配置兼容 |
| **Android 深度集成与防误杀保活** | 分应用代理（全部 / 白名单 / 黑名单 + 一键「智能代理 / 绕过大陆」预设，自动排除自身防回环）、连接期间自动对最近任务隐藏卡片（防 ColorOS / HyperOS 一键清理误杀）、电池优化白名单与「始终开启 VPN」快捷引导、快捷设置磁贴与默认关闭的开机自启 |
| **应用内自动 / 手动更新** | 内置 GitHub Releases 更新检查器，支持自动检测、应用内流式下载、`SHA256SUMS.txt` 强校验与 `FileProvider` 一键覆盖安装（全版本固定发布证书签名，无缝升级零冲突） |
| **桌面端同源品牌生态** | 与桌面版 [Clash Macaron](https://github.com/nix18/clash-macaron) 共享统一品牌图标、马卡龙 60-30-10 配色体系与无损 YAML 配置格式 |
| **Android 15+ 16KB 页对齐** | Rust (`libclash_macaron.so`) 与 Go (`libclash.so`) 均强制开启 `-Wl,-z,max-page-size=16384`，并通过 `llvm-readelf` 自动化验收 |

---

## 双进程安全架构

<p align="center">
  <img src="images/architecture-diagram.svg" alt="Clash Macaron Android 双进程零 TCP 架构图" width="100%" />
</p>

### 关键工程约束
- **`android_fdsan` 零崩溃契约**：`ClashVpnService` 调用 `pfd.detachFd()` 将 TUN 文件描述符唯一所有权移交 Go `nativeStartTun`，Kotlin 侧绝不重复 `close()`；若 TUN 启动失败，Go 侧负责精确关闭一次。
- **后台 UI 休眠节能**：`ClashActivity.onPause()` 触发 `nativeOnLifecyclePause(true)`，自动暂停主进程 1 Hz 遥测轮询；返回前台后无缝恢复。
- **延迟测速防抖聚合**：并发度受 `Semaphore(8)` 约束，测速结果每 `200ms` 聚合刷新一次 UI，避免大量节点并发测速造成掉帧。
- **无损配置防损坏**：采用同目录临时文件 + `fsync` + 原子 `rename` 写入，遇到损坏 YAML 自动备份为 `.bak.<timestamp>` 后恢复默认配置。

---

## Android 权限与隐私说明

Clash Macaron Android **不包含任何分析 SDK、广告库或遥测上报**，并设置 `android:allowBackup="false"` 防止订阅密钥被云备份同步。

| 权限 | 用途 | 触发与控制 |
| --- | --- | --- |
| `INTERNET` / `ACCESS_NETWORK_STATE` | 代理转发、订阅拉取及监听系统上游 DNS 变化 | 核心必需 |
| `BIND_VPN_SERVICE`（系统受保护） | 通过 Android `VpnService` 建立设备级 TUN 通道 | 仅在用户主动点击连接并确认系统 VPN 授权弹窗后生效 |
| `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_SPECIAL_USE` | Android 14+ 维持 `:vpn` 常驻前台服务与低打扰状态通知 | 仅在 VPN 运行期间激活，断开即移除 |
| `POST_NOTIFICATIONS` | Android 13+ 显示常驻连接状态通知及快捷断开按钮 | 首次启动请求，拒绝不影响 VPN 建立 |
| `QUERY_ALL_PACKAGES` | 仅用于在本地“设置 -> 分应用代理”页面列出已安装应用名称与包名 | **纯本地读取，绝不上传任何应用列表** |
| `RECEIVE_BOOT_COMPLETED` | 配合 `BootReceiver` 实现重启后自动恢复 VPN | **Manifest 默认禁用**，仅在用户手动开启开关后通过 `PackageManager` 启用 |

### GrapheneOS / 安全强化系统 FAQ（内存动态代码加载 DCL）
- **零外部可执行文件派生**：Clash Macaron 将 Mihomo 直接编译为随 APK 打包的原生共享库 `libclash.so`（不从可写数据目录释放或执行外部二进制），完全符合 Android W^X 与 `noexec` 沙箱策略。
- **GrapheneOS 兼容性提示**：如果你在 GrapheneOS 上启用了严格的 *Exploit Protection* 并遇到 Go 运行时或 GLES 驱动的兼容性拦截，可在 `设置 -> 应用 -> Clash Macaron -> Exploit protection` 中按需开启 **Enable native code debugging** 或检查 **Dynamic code loading via memory (DCL)** 设置（本项目 Rust 侧与 Go 侧均不下载或执行任何外部代码，仅涉及系统图形驱动/运行时的标准内存映射）。

---

## 三层零作弊自动化验证体系

每一次 PR 与 Release 发布都必须通过完整的三层真机级验收闸门：

1. **Tier 1 — Host Rust 逻辑、Slint 无头 UI 与字体校验**
   - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`
   - 包含 `cm-types` WCAG 对比度与配置无损测试、`cm-core` 离线路由推演 / IPC Bearer 鉴权测试、`cm-ui` `i-slint-backend-testing` 全流程交互测试及 `cm-android` JSON/事件单元测试
   - `python3 scripts/subset_font.py --verify-coverage` 校验 100% UI 字符覆盖率
   - `arm64-v8a` 与 `x86_64` 双架构 Android `cargo ndk` 交叉编译校验（覆盖默认 release 与 `ci-walkthrough` 特性）及 Go UDS 鉴权网关单元测试（`go test ./...`）
2. **Tier 2 — 16KB ELF 页对齐强校验**
   - `scripts/verify_elf_16kb.sh` 解包 APK 内所有 `lib/*/*.so`，使用 `llvm-readelf -lW` 断言每个 `PT_LOAD` 段对齐均为 `0x4000` 或 `0x10000`
3. **Tier 3 — 真实 Android API 34 x86_64 KVM 模拟器端到端走查（`scripts/ci_walkthrough.py`）**
   - **零作弊触控**：仅使用 debug 构建只读几何探针获取按钮坐标，全程通过真实 `adb shell input tap` 点击切换 4 个底栏标签与亮暗主题，并校验截屏非黑屏、Vanilla Oat / Midnight Cocoa 调色板像素存在、相邻界面像素差异 `> 4%`
   - **真实订阅与双进程隧道闭环**：向运行中的 App 发送真实 `clash://install-config?...` 深度链接 -> 点击连接并真实点击 Android 系统 VPN 授权弹窗 -> 断言主进程与 `:vpn` 进程双活 -> 断言 TCP `9090` 未监听 -> 经由 `:vpn` 本地混合代理 `127.0.0.1:7890` 发起真实 HTTP 请求并验证 `200 OK (CLASH_MACARON_PROXY_OK)` -> 校验 `:vpn` 进程 `Total PSS < 110 MB` -> 测试退后台重入持久化 -> 干净断开
   - **零崩溃 Logcat 门禁**：扫描完整 `adb logcat`，发现任何涉及本应用的 `FATAL EXCEPTION`、`Fatal signal`、`ANR in`、`panicked at`、`SIGSEGV`、`SIGABRT`、`fdsan`、`JNI DETECTED ERROR`、`JNI ERROR`、`SecurityException` 立即失败并上传全部截图与日志产物

---

## 本地构建与调试

### 环境依赖
- **Rust** `stable`（安装 `aarch64-linux-android` 与 `x86_64-linux-android` target）+ [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Go** `1.23+`
- **JDK** `17` & **Gradle** `8.11.1`
- **Android SDK**（API 35）& **Android NDK** `30.0.16248370`
- **Python 3**（构建字体需 `fonttools`，运行模拟器走查需 `Pillow`）

### 编译步骤（以 `arm64-v8a` 为例）

```bash
# 1. 运行 Rust 单元测试与字体覆盖率校验
cd rust && cargo test --workspace && cd ..
python3 scripts/subset_font.py --verify-coverage

# 2. 编译 Go Mihomo c-shared 核心 (libclash.so, 16KB ELF 对齐)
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

# 3. 编译 Rust Slint UI 与 JNI 桥接 (libclash_macaron.so)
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

### 运行本地模拟器端到端走查
确保已连接 Android 模拟器（建议 API 34 `x86_64`）并已编译 `x86_64` debug APK：

```bash
python3 scripts/ci_walkthrough.py \
  --apk android/app/build/outputs/apk/debug/app-debug.apk \
  --out ci-artifacts
```

---

## 开源许可与致谢

- 本项目主体源码遵循 **[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)** 发布。
- UI 框架使用 **[Slint](https://slint.dev/)**（GPLv3 开源许可兼容）。
- 代理内核基于 **[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)**（GPL-3.0）。
- 内嵌字体 `MacaronSansCJK.ttf` 衍生自 Google **[Noto Sans SC](https://fonts.google.com/noto/specimen/Noto+Sans+SC)**，遵循 **SIL Open Font License 1.1 (OFL-1.1)**。
