<div align="center">
  <img src="images/macaron-logo.png" alt="Clash Macaron Android Logo" width="112" height="112" />

  <h1>Clash Macaron Android</h1>

  <p>
    Rust（Slint 1.19）と分離 <code>:vpn</code> Mihomo コアで構築した Android プロキシクライアント
  </p>

  <p>
    <a href="README.md">简体中文</a> ·
    <a href="README_EN.md">English</a> ·
    <a href="README_JA.md"><strong>日本語</strong></a>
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

## 画面プレビュー

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/preview-android-ja-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="images/preview-android-ja-light.png" />
    <img src="images/preview-android-ja-light.png" alt="Clash Macaron Android 画面プレビュー" width="100%" />
  </picture>
</p>

ライト / ダークテーマ（システム連動・手動切替）および簡体字中国語・English・日本語の 3 言語に対応しています。

---

## 主な機能

| 分類 | 内容 |
| --- | --- |
| **ネイティブ Rust UI** | Slint 1.19（`android-activity` + Skia OpenGL ES）で描画。WebView や Jetpack Compose に非依存 |
| **CJK フォント＆システムフォールバック** | UI 使用文字向けにサブセット化した `MacaronSansCJK.ttf`（CI で 100% カバレッジ検証）に加え、Android の `font_fallback.xml` / `fonts.xml` からシステム CJK・多言語フォントをフォールバック登録し、アプリ名やノード名の文字欠けを防止 |
| **地域コード表示** | ノード名の国旗絵文字（`🇭🇰` / `🇯🇵` / `🇺🇸` など）を `[HK]` / `[JP]` / `[US]` のテキストタグへ変換 |
| **デュアルプロセス分離** | 回収可能な UI プロセスと独立した `:vpn` プロセスを分離。`:vpn` 側は Go `c-shared` `libclash.so`（Mihomo v1.19.35 + `sing-tun` gVisor、MTU `1500`、`GOMEMLIMIT=36 MiB`、`GOGC=20`）で稼働 |
| **プライベート UDS IPC** | `noBackupFilesDir/ipc/mihomo.sock`（ディレクトリ `0700`・ソケット `0600`）で通信し、セッション毎の 256-bit Bearer トークンで認証。TCP `:9090` は公開しません |
| **ノード操作＆3 方式同時計測** | **実接続（既定：コア経由の Web 実遅延を計測、既定 Google `generate_204`・任意 URL 指定および Cloudflare / Apple プリセット対応）** / **TCPing** / **Ping（非特権 ICMP）** と `4 / 8 / 16 / 32` 同時計測数に対応。各プロキシグループ見出しに選択中ノードへのワンタップ位置特定ボタンを搭載。未接続時の遅延計測および 30 分 TTL のローカルキャッシュ保存に対応 |
| **オフライン経路プレビュー** | VPN 起動前でもドメイン・IP・ポート・TCP/UDP から一致ルールと最終出口チェーンを確認可能 |
| **GeoData 同梱** | SHA-256 検証済み `geoip.metadb` / `GeoIP.dat` / `GeoSite.dat` を APK に内蔵し、起動前の Android DNS 注入とローカルポート衝突回避を実施 |
| **通知バー速度表示** | ステータスバー通知に上下通信速度と現在ノードを表示し、通知上から **ルール / グローバル / ダイレクト** 切替と切断が可能 |
| **プロファイル取込と互換性** | `clash://`・`mihomo://` ディープリンク（`install-plugin`・非 `http(s)` を拒否）、クリップボード貼付、Android SAF YAML 選択、Base64 / 共有 URI 解析に対応。デスクトップ版 [Clash Macaron](https://github.com/nix18/clash-macaron) と YAML 互換 |
| **アプリ別プロキシ＆常駐対策** | 全体 / 許可 / 除外（ワンタッププリセット・自アプリ自動除外）、VPN バイパス許可切替（既定オフ：Google Play / FCM 通知を VPN 経由に固定）、接続中の履歴カード非表示、バッテリー最適化除外・常時接続 VPN 設定への導線、クイック設定タイル、任意有効化の起動時自動接続 |
| **アプリ内アップデート** | `6 / 12（既定）/ 24` 時間ごとの自動確認（停止可）および手動確認に対応。新バージョン検出時は通知を表示し、該当バージョンのスキップ、`SHA256SUMS.txt` 検証、`FileProvider` による固定署名上書き更新に対応 |
| **Android 15+ 16KB ELF** | `libclash_macaron.so`・`libclash.so` とも `-Wl,-z,max-page-size=16384` でリンクし、CI で `llvm-readelf` 検証 |

---

## デュアルプロセス構成

<p align="center">
  <img src="images/architecture-diagram.svg" alt="Clash Macaron Android デュアルプロセス構成図" width="100%" />
</p>

### 主な実装ポイント
- **TUN FD の単独移譲**：`ClashVpnService` が `pfd.detachFd()` で TUN fd の所有権を Go `nativeStartTun` へ渡し、Kotlin 側で二重クローズしないことで `android_fdsan` 異常を防止します。
- **バックグラウンド時のメモリ解放**：UI 非表示時にテレメトリ更新を停止し、非アクティブなリストモデルと `MMDB_CACHE` を破棄して Bionic `mallopt(M_PURGE_ALL / M_PURGE)` で空きヒープを OS へ返却します。接続一覧・ログの取得は診断画面を開いている間のみ行い、通常時は軽量 `/cm-stats` を使用します。`:vpn` 側も起動直後に `runtime.GC(); debug.FreeOSMemory()` を実行し、`BootReceiver` / `VpnKeepAliveReceiver` / `ClashTileService` を `:vpn` 側で処理して不要な UI プロセス起動を抑えます。
- **遅延表示の集約更新**：一括遅延測定の結果を `200ms` 間隔でまとめて反映し、大量ノード時の描画負荷を抑えます。
- **アトミック設定保存**：一時ファイル + `fsync` + `rename` で保存し、破損した YAML は `.bak.<timestamp>` に退避して復旧します。

---

## 権限とプライバシー

解析 SDK・広告・外部テレメトリ送信は含まれていません。また `android:allowBackup="false"` を指定し、購読 URL や認証情報がクラウドバックアップへ同期されないようにしています。

| 権限 | 用途 | 備考 |
| --- | --- | --- |
| `INTERNET` / `ACCESS_NETWORK_STATE` | プロキシ通信、購読取得、システム DNS 監視 | 必須 |
| `BIND_VPN_SERVICE` | Android `VpnService` による TUN インターフェース構築 | ユーザーが接続操作・VPN 許可を行った場合のみ有効 |
| `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_SPECIAL_USE` | Android 14+ で `:vpn` 前台サービスと通知を維持 | VPN 稼働中のみ有効 |
| `POST_NOTIFICATIONS` | Android 13+ で速度通知と操作ボタンを表示 | 任意（拒否しても VPN は利用可能） |
| `QUERY_ALL_PACKAGES` | 「設定 → アプリ別プロキシ」の一覧表示 | 端末内のみで使用し外部送信なし |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | バッテリー最適化除外の申請 | 設定画面のボタン押下時のみ要求 |
| `RECEIVE_BOOT_COMPLETED` | 端末再起動後の自動接続（`BootReceiver`） | 初期無効。設定オン時のみ有効化 |

### GrapheneOS / セキュリティ強化環境について
- Mihomo は APK 内の標準共有ライブラリ（`libclash.so`）としてロードされ、書き込み可能な領域への展開・`exec()` を行いません（W^X / `noexec` 準拠）。
- 厳格な *Exploit Protection* 環境で Go ランタイムや GLES のメモリマッピングが制限される場合は、`設定 → アプリ → Clash Macaron → Exploit protection` にて **Dynamic code loading via memory (DCL)** または **Enable native code debugging** をご確認ください。

---

## CI 自動検証

PR およびリリースビルドでは以下の 3 段階の検証を実行します：

1. **ホスト検証**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`python3 scripts/subset_font.py --verify-coverage`、Go `go test ./...`、および `arm64-v8a` / `x86_64` の `cargo ndk` クロスコンパイル。
2. **16KB ELF 検証**：`scripts/verify_elf_16kb.sh` で APK 内すべての `.so` を検査し、`llvm-readelf -lW` で全 `PT_LOAD` セグメントが `0x4000` または `0x10000` であることを確認。
3. **Android API 34 KVM エミュレータ E2E テスト（`scripts/ci_walkthrough.py`）**：`adb shell input tap` による全タブ・テーマ切替検証、`clash://` ディープリンク取込、VPN 接続、両プロセス稼働および TCP `:9090` 非待受確認、`127.0.0.1:7890` 経由の実 HTTP 疎通、`:vpn` `Total PSS < 110 MB` 確認、バックグラウンド復帰確認、および logcat クラッシュ検出。

---

## ローカルビルド手順

### 必要なツール
- **Rust** `stable`（`aarch64-linux-android` / `x86_64-linux-android` ターゲット）+ [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Go** `1.23+`
- **JDK** `17` & **Gradle** `8.11.1`
- **Android SDK**（API 35）& **Android NDK** `30.0.16248370`
- **Python 3**（フォント生成：`fonttools`、エミュレータ検証：`Pillow`）

### ビルド例（`arm64-v8a`）

```bash
# 1. Rust テストとフォント網羅チェック
(cd rust && cargo test --workspace)
python3 scripts/subset_font.py --verify-coverage

# 2. Go Mihomo c-shared コアをビルド (libclash.so, 16KB アラインメント)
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

# 3. Rust Slint UI & JNI ライブラリをビルド (libclash_macaron.so)
(
  cd rust
  cargo ndk -t arm64-v8a --platform 26 \
    -o ../android/app/src/main/jniLibs \
    build -p cm-android --release
)

# 4. APK ビルドと 16KB ELF 検証
(cd android && gradle assembleRelease -PabiFilter=arm64-v8a)
bash scripts/verify_elf_16kb.sh android/app/build/outputs/apk/release/app-release-unsigned.apk
```

### エミュレータ E2E テスト実行

```bash
python3 scripts/ci_walkthrough.py \
  --apk android/app/build/outputs/apk/debug/app-debug.apk \
  --out ci-artifacts
```

---

## ライセンスと謝辞

- ソースコード：[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)
- UI フレームワーク：[Slint](https://slint.dev/)
- プロキシコア：[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)（GPL-3.0）
- 同梱フォント `MacaronSansCJK.ttf` は [Noto Sans SC](https://fonts.google.com/noto/specimen/Noto+Sans+SC)（SIL OFL-1.1）を基にサブセット化しています
