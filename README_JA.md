<div align="center">
  <img src="images/macaron-logo.png" alt="Clash Macaron Android Logo" width="112" height="112" />

  <h1>Clash Macaron Android</h1>

  <p>
    <strong>純 Rust（Slint 1.19）+ 分離 <code>:vpn</code> Mihomo コア · 目に優しいソフトマカロン系 Android プロキシクライアント</strong>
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

## 画面プレビュー（ライト / ダーク自動切替）

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/preview-android-ja-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="images/preview-android-ja-light.png" />
    <img src="images/preview-android-ja-light.png" alt="Clash Macaron Android 実際の画面プレビュー" width="100%" />
  </picture>
</p>

> **Soft Macaron 60-30-10 カラーシステム**：ライトテーマは眩しい純白 `#FFFFFF` を排した **バニラオーツ（`#F7F3EC`）**、ダークテーマは温かみのある **ミッドナイトココア（`#1F1C22`）** を採用。全テキストと 5 色のパステルバッジはユニットテストで WCAG AA/AAA コントラスト比を検証済みです。

---

## 主な機能

| 分類 | 実装詳細 |
| --- | --- |
| **純 Rust モバイル UI** | **Slint 1.19**（`android-activity` + Skia OpenGL ES ハードウェアレンダラ）を採用。WebView や大規模な JVM UI フレームワークへの依存なし |
| **SIL-OFL CJK フォント内蔵** | Noto Sans SC から決定的にサブセット化した `MacaronSansCJK.ttf` を同梱し、CI で UI 文字列 100% カバレッジを強制検証（文字化けゼロ） |
| **ISO 地域コードバッジ** | ノード名の国旗絵文字（`🇭🇰` / `🇯🇵` / `🇺🇸` など）を UTF-8 安全に `[HK]` / `[JP]` / `[US]` のマカロンバッジへ変換 |
| **デュアルプロセス分離** | 回収可能な UI プロセスと独立した `:vpn` プロセスを完全分離。Go `c-shared` `libclash.so`（Mihomo v1.19.35 + `sing-tun` gVisor）に `GOMEMLIMIT=48 MiB`・`GOGC=25`・`75% RLIMIT_NOFILE` ガードを搭載 |
| **ゼロ TCP プライベート IPC** | Go 製 UDS 認証ゲートウェイが `noBackupFilesDir/ipc/mihomo.sock`（`0700` プライベートディレクトリ・待受開始前に `0600` 固定）で稼働し、セッション毎にローテーションされる **定数時間比較 256-bit CSPRNG Bearer トークン** を厳格検証。TCP `:9090` は一切公開しません |
| **オフライン経路プレビュー** | VPN 起動前でもドメイン・IP・ポート・TCP/UDP を入力して、純 Rust NFA ルールエンジンによる一致ルールと最終出口チェーンを即座に確認可能 |
| **GeoData 内蔵＆高速コールドスタート** | SHA-256 検証済み `geoip.metadb` / `GeoIP.dat` / `GeoSite.dat` を APK に同梱し、コア起動前の Android DNS 注入とポート衝突回避で Wi-Fi・モバイル回線とも初回接続を高速化（実機 `< 300ms`） |
| **通知バー速度表示＆ワンタップ切替** | ステータスバー通知にリアルタイム上下速度を表示し、通知上から直接 **ルール / グローバル / ダイレクト** 切替と VPN 切断を実行可能 |
| **未接続時レイテンシ計測＆キャッシュ永続化** | VPN 未接続時でも遅延計測が可能。選択ノードと遅延キャッシュ（30 分 TTL）を原子保存し、再起動や再接続でも状態を維持 |
| **柔軟なプロファイル取込** | `clash://`・`mihomo://` ディープリンク（`install-plugin` や非 `http(s)` URL を厳格に拒否）、マルチ戦略サブスクリプション取得（YAML / Base64 / 共有 URI）、クリップボード貼付、Android SAF YAML 選択、デスクトップ互換のロスレス YAML 保存 |
| **アプリ別プリセット＆バックグラウンド常駐強化** | アプリ別プロキシ（全体 / 許可 / 除外＋ワンタップ「スマートプロキシ / 中国バイパス」プリセット、自アプリ自動除外）、接続中の履歴カード自動非表示（OEM 一括終了対策）、バッテリー最適化除外・常時接続 VPN 案内、クイック設定タイル、オプトイン式自動起動 |
| **アプリ内自動 / 手動アップデート** | GitHub Releases の自動・手動チェック、ストリーミング取得、`SHA256SUMS.txt` 厳格検証、`FileProvider` による固定署名シームレス上書き更新に対応 |
| **デスクトップ版との統一ブランド** | デスクトップ版 [Clash Macaron](https://github.com/nix18/clash-macaron) と統一アプリアイコン・ソフトマカロン配色・ロスレス YAML 互換性を共有 |
| **Android 15+ 16KB ELF 対応** | `libclash_macaron.so`・`libclash.so` ともに `-Wl,-z,max-page-size=16384` でリンクし、`llvm-readelf` により CI で自動検証 |

---

## デュアルプロセス・アーキテクチャ

<p align="center">
  <img src="images/architecture-diagram.svg" alt="Clash Macaron Android デュアルプロセス構成図" width="100%" />
</p>

### 信頼性・セキュリティ設計
- **`android_fdsan` 厳守**：`ClashVpnService` は `pfd.detachFd()` で TUN ファイルディスクリプタの単独所有権を Go `nativeStartTun` へ移譲し、二重クローズを防止。起動失敗時も Go 側が 1 回だけ確実にクローズします。
- **バックグラウンド休止省電力**：`ClashActivity.onPause()` で `nativeOnLifecyclePause(true)` を通知し、UI 非表示中は 1 Hz テレメトリ更新を自動休止します。
- **遅延測定の 200ms 集約**：`Semaphore(8)` で同時測定数を制御し、`200ms` 間隔でまとめて UI へ反映することでカクつきを抑制します。
- **破損耐性アトミック保存**：一時ファイル + `fsync` + `rename` で設定を原子的保存し、破損した YAML は `.bak.<timestamp>` へ自動退避して復旧します。

---

## Android 権限とプライバシー

Clash Macaron Android には **解析 SDK・広告・外部テレメトリ送信が一切含まれていません**。また `android:allowBackup="false"` を指定し、購読 URL やシークレットがクラウドバックアップへ流出することを防ぎます。

| 権限 | 用途 | 制御範囲 |
| --- | --- | --- |
| `INTERNET` / `ACCESS_NETWORK_STATE` | プロキシ通信、購読取得、システム DNS 変更監視 | コア機能に必須 |
| `BIND_VPN_SERVICE`（システム保護） | Android `VpnService` による TUN インターフェース構築 | ユーザーが接続操作し VPN 同意ダイアログを承認した場合のみ有効 |
| `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_SPECIAL_USE` | Android 14+ で `:vpn` を安定稼働させ常駐通知を表示 | VPN 稼働中のみ有効 |
| `POST_NOTIFICATIONS` | Android 13+ で常駐ステータス通知および停止アクションを表示 | 任意（拒否しても VPN 自体は動作） |
| `QUERY_ALL_PACKAGES` | ローカルの「設定 → アプリ別プロキシ」選択一覧表示のみに使用 | **端末内のみで処理し、アプリ一覧の外部送信は一切なし** |
| `RECEIVE_BOOT_COMPLETED` | 端末再起動後の `BootReceiver` 自動接続に使用 | **初期状態は無効**。ユーザーが設定をオンにした場合のみ有効化 |

### GrapheneOS / 強化版 Android FAQ（メモリ内 DCL について）
- **外部バイナリ実行なし**：Mihomo コアは APK 内の標準ネイティブ共有ライブラリ（`libclash.so`）としてロードされ、書き込み可能なデータ領域への展開・`exec()` を一切行いません（W^X / `noexec` ポリシーに準拠）。
- **GrapheneOS での注意点**：本アプリは実行時に外部コードを取得・実行しません。厳格な *Exploit Protection* 設定により Go ランタイムや GLES ドライバのメモリマッピングが制限される場合は、`設定 → アプリ → Clash Macaron → Exploit protection` にて **Dynamic code loading via memory (DCL)** または **Enable native code debugging** の設定をご確認ください。

---

## 3 段階・ゼロチート自動検証パイプライン

すべての PR およびリリースビルドで以下の 3 段階ゲートを実行します：

1. **Tier 1 — ホスト Rust テスト・Slint ヘッドレス UI・フォント網羅検証**
   - `cargo fmt --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo test --workspace`
   - `cm-types` WCAG・設定往復テスト、`cm-core` 経路推演・Bearer IPC テスト、`cm-ui` `i-slint-backend-testing` 全画面テスト、`cm-android` ブリッジ単体テスト
   - `python3 scripts/subset_font.py --verify-coverage` による UI 文字 100% カバレッジ検証
   - `arm64-v8a`・`x86_64` 両 ABI での Android `cargo ndk` クロスコンパイル検証（デフォルト release および `ci-walkthrough`）と Go UDS 認証ゲートウェイ単体テスト（`go test ./...`）
2. **Tier 2 — 16KB ELF アラインメント検証**
   - `scripts/verify_elf_16kb.sh` が APK 内の全 `lib/*/*.so` を検査し、`llvm-readelf -lW` で全 `PT_LOAD` セグメントが `0x4000` または `0x10000` であることを保証
3. **Tier 3 — 実機級 Android API 34 x86_64 KVM エミュレータ E2E ウォークスルー（`scripts/ci_walkthrough.py`）**
   - **本物のタップ操作と描画検証**：デバッグ専用の読み取り専用ジオメトリプローブから座標を取得し、実際の `adb shell input tap` で全 4 タブとライト/ダーク切替を操作。非黒画面・マカロン配色ピクセル・画面間差分 `> 4%` を検証
   - **ディープリンク・`:vpn` 隔離・プロキシ実通信**：実アプリへ `clash://install-config?...` を送信 → 接続タップ＆Android VPN 許可ダイアログ実タップ → メインプロセスと `:vpn` プロセス両方の稼働確認 → TCP `9090` 非待受確認 → `:vpn` の `127.0.0.1:7890` 経由で実 HTTP `200 OK (CLASH_MACARON_PROXY_OK)` を検証 → `:vpn` `Total PSS < 110 MB` を確認 → ホーム遷移・再復帰永続性確認 → 正常切断
   - **Logcat クラッシュ厳格ゲート**：本アプリ関連の `FATAL EXCEPTION`、`Fatal signal`、`ANR in`、`panicked at`、`SIGSEGV`、`SIGABRT`、`fdsan`、`JNI DETECTED ERROR`、`JNI ERROR`、`SecurityException` を 1 件でも検出したら即失敗

---

## ローカルビルド手順

### 必要なツール
- **Rust** `stable`（`aarch64-linux-android` / `x86_64-linux-android` ターゲット追加済み）+ [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Go** `1.23+`
- **JDK** `17` &amp; **Gradle** `8.11.1`
- **Android SDK**（API 35）&amp; **Android NDK** `30.0.16248370`
- **Python 3**（フォント生成：`fonttools`、エミュレータ検証：`Pillow`）

### ビルドコマンド（`arm64-v8a` 例）

```bash
# 1. Rust テストとフォント網羅チェック
(cd rust && cargo test --workspace)
python3 scripts/subset_font.py --verify-coverage

# 2. Go Mihomo c-shared コアをビルド (libclash.so, 16KB ELF)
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

# 4. APK をビルドし 16KB ELF アラインメントを検証
(cd android && gradle assembleRelease -PabiFilter=arm64-v8a)
bash scripts/verify_elf_16kb.sh android/app/build/outputs/apk/release/app-release-unsigned.apk
```

### エミュレータ E2E ウォークスルーの実行

```bash
python3 scripts/ci_walkthrough.py \
  --apk android/app/build/outputs/apk/debug/app-debug.apk \
  --out ci-artifacts
```

---

## ライセンスと謝辞

- 本プロジェクトのソースコードは **[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)** の下で公開されています。
- UI フレームワークには **[Slint](https://slint.dev/)**（GPLv3 互換オープンソースライセンス）を使用しています。
- プロキシコアには **[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)**（GPL-3.0）を使用しています。
- 内蔵フォント `MacaronSansCJK.ttf` は Google **[Noto Sans SC](https://fonts.google.com/noto/specimen/Noto+Sans+SC)** を基にサブセット化されており、**SIL Open Font License 1.1 (OFL-1.1)** に従います。
