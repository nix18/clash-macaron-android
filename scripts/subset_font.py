#!/usr/bin/env python3
"""Reproducible SIL-OFL CJK font builder & i18n glyph coverage verifier for Clash Macaron.

Downloads NotoSansSC variable TTF (SIL Open Font License 1.1) from Google Fonts,
instantiates a crisp static Regular weight (wght=400), and subsets it to cover:
- Full Basic Latin, Latin-1 Supplement, General Punctuation, Arrows & Box/Math symbols
- Common Simplified & Traditional Chinese characters (GB2312 Level 1 + clash/network/geo terms)
- Full Hiragana & Katakana (for Japanese UI & JP airport node names)
- Every single character present across all Rust/Slint source files in rust/crates/cm-ui/

Usage:
  python -X utf8 scripts/subset_font.py --build
  python -X utf8 scripts/subset_font.py --verify-coverage
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import urllib.request
from pathlib import Path

from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

REPO_ROOT = Path(__file__).resolve().parent.parent
FONT_OUTPUT = REPO_ROOT / "rust" / "crates" / "cm-ui" / "assets" / "fonts" / "MacaronSansCJK.ttf"
CACHE_DIR = REPO_ROOT / "scripts" / ".cache"
UPSTREAM_URLS = [
    "https://raw.githubusercontent.com/google/fonts/main/ofl/notosanssc/NotoSansSC%5Bwght%5D.ttf",
    "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/notosanssc/NotoSansSC%5Bwght%5D.ttf",
]

# Core Unicode ranges: ASCII, Latin-1, Punctuation, Arrows, Geometric/Misc Symbols,
# CJK Symbols & Punctuation, Hiragana, Katakana, Half/Fullwidth Forms.
BASE_UNICODES = (
    list(range(0x0020, 0x007F))
    + list(range(0x00A0, 0x0100))
    + list(range(0x2000, 0x206F))
    + list(range(0x2190, 0x21FF))
    + list(range(0x2500, 0x25A0))
    + list(range(0x2600, 0x2606))
    + [0x2713, 0x2714, 0x2715, 0x2716, 0x2717, 0x2718, 0x00D7, 0x2022, 0x2026, 0x2212]
    + list(range(0x3000, 0x303F))
    + list(range(0x3040, 0x309F))  # Hiragana
    + list(range(0x30A0, 0x30FF))  # Katakana
    + list(range(0xFF00, 0xFF60))  # Fullwidth ASCII/punctuation
)

# Common Clash / Proxy / Network / Geo / Android Chinese & Japanese vocabulary
EXTRA_CHARS = (
    "代理节点配置规则设置首页网络流量日志连接延迟测速订阅导入剪贴板本地文件深度链接"
    "系统主题浅色深色跟随自动语言简体中文繁體日本語英文开机自启后台保活分应用代理"
    "全局直连自动选择故障转移负载均衡智能路由推演解析命中目标协议端口地址内存占用"
    "启动停止已连接未连接正在连接核心版本内核更新检查下载校验失败成功警告提示关闭"
    "刷新清空复制粘贴搜索过滤排序隐藏离线展开折叠全部白名单黑名单绕过局域网私有"
    "香港台湾日本新加坡美国英国德国法国韩国荷兰加拿大澳大利亚印度土耳其阿根廷巴西"
    "俄罗斯意大利西班牙瑞士瑞典挪威芬兰波兰马来西亚泰国越南菲律宾印尼迪拜中转专线"
    "家宽住宅原生解锁流媒体游戏低延迟高速倍率节点组策略组覆写分流提供者在线离线超时"
    "可用剩余已用流量到期时间上传下载速率总计活跃已关闭进程包名用户应用系统应用权限"
    "通知栏快捷磁贴锁屏常驻内存回收轻量护眼马卡龙燕麦奶霜午夜可可香芋薄荷樱花蜜桃"
    "連線設定規則訂閱節點延遲測速複製貼上搜尋過濾排序展開折疊關閉開啟備份還原診断"
    "ホームプロキシプロファイルルール設定接続切断遅延測定更新インポート検索保存削除"
    "テーマライトダーク言語日本語自動起動アプリ別プロキシ診断ログメモリ使用量速度"
)


def gb2312_level1_codepoints() -> list[int]:
    """Return GB2312 Level 1 (3,755 most common Simplified Chinese characters)."""
    cps: list[int] = []
    # GB2312 Level 1 spans rows 16..55 (0xB0..0xD7), cols 1..94 (0xA1..0xFE)
    for lead in range(0xB0, 0xD8):
        for trail in range(0xA1, 0xFF):
            if lead == 0xD7 and trail >= 0xFA:
                continue
            try:
                ch = bytes([lead, trail]).decode("gb2312")
                if len(ch) == 1:
                    cps.append(ord(ch))
            except UnicodeDecodeError:
                pass
    return cps


def scan_ui_source_codepoints() -> set[int]:
    """Scan all .slint and .rs files in cm-ui for non-control characters used in UI copy."""
    ui_dir = REPO_ROOT / "rust" / "crates" / "cm-ui"
    found: set[int] = set()
    if not ui_dir.exists():
        return found
    for ext in ("*.slint", "*.rs"):
        for path in ui_dir.rglob(ext):
            text = path.read_text(encoding="utf-8", errors="ignore")
            for ch in text:
                cp = ord(ch)
                # Ignore control chars & Regional Indicator emojis (transliterated to ISO badges)
                if cp < 0x20 or (0x1F1E6 <= cp <= 0x1F1FF):
                    continue
                found.add(cp)
    return found


def download_upstream_font() -> Path:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    cached = CACHE_DIR / "NotoSansSC-VF.ttf"
    if cached.exists() and cached.stat().st_size > 1_000_000:
        return cached
    last_err: Exception | None = None
    for url in UPSTREAM_URLS:
        try:
            print(f"[subset_font] Downloading {url} ...")
            req = urllib.request.Request(url, headers={"User-Agent": "clash-macaron-font-builder/0.1"})
            with urllib.request.urlopen(req, timeout=60) as resp:
                data = resp.read()
            if len(data) < 1_000_000:
                raise RuntimeError(f"unexpected small response: {len(data)} bytes")
            cached.write_bytes(data)
            print(f"[subset_font] Cached {len(data) / 1_048_576:.2f} MiB -> {cached}")
            return cached
        except Exception as err:  # noqa: BLE001
            last_err = err
            print(f"[subset_font] Mirror failed ({url}): {err}", file=sys.stderr)
    raise RuntimeError(f"Failed to download NotoSansSC variable font: {last_err}")


def build_font() -> None:
    src_path = download_upstream_font()
    print("[subset_font] Instantiating static Regular weight (wght=400) ...")
    font = TTFont(str(src_path))
    if "fvar" in font:
        font = instancer.instantiateVariableFont(font, {"wght": 400}, inplace=True)

    unicodes = set(BASE_UNICODES)
    unicodes.update(gb2312_level1_codepoints())
    unicodes.update(ord(ch) for ch in EXTRA_CHARS)
    unicodes.update(scan_ui_source_codepoints())

    options = Options()
    options.layout_features = ["kern", "liga", "ccmp", "locl"]
    options.hinting = False
    options.desubroutinize = True
    options.name_IDs = [0, 1, 2, 3, 4, 5, 6, 13, 14]  # Preserve SIL-OFL copyright & license metadata

    subsetter = Subsetter(options=options)
    subsetter.populate(unicodes=sorted(unicodes))
    subsetter.subset(font)

    # Normalize static family metadata so Slint `default-font-family: "Macaron Sans CJK"`
    # resolves deterministically across Windows, Linux, and all Android OEMs (while preserving
    # SIL-OFL copyright/license name records 0, 13, 14).
    name_tbl = font["name"]
    for nid, val in [
        (1, "Macaron Sans CJK"),
        (2, "Regular"),
        (4, "Macaron Sans CJK Regular"),
        (6, "MacaronSansCJK-Regular"),
        (16, "Macaron Sans CJK"),
        (17, "Regular"),
    ]:
        name_tbl.setName(val, nid, 3, 1, 0x409)
        name_tbl.setName(val, nid, 1, 0, 0)
    if "OS/2" in font:
        font["OS/2"].usWeightClass = 400

    FONT_OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    font.save(str(FONT_OUTPUT))
    size_mb = FONT_OUTPUT.stat().st_size / 1_048_576
    cmap = font.getBestCmap() or {}
    print(f"[subset_font] Built {FONT_OUTPUT} ({size_mb:.2f} MiB, {len(cmap)} mapped glyphs)")


def verify_coverage() -> int:
    if not FONT_OUTPUT.is_file():
        print(f"[subset_font] ERROR: missing font file {FONT_OUTPUT}", file=sys.stderr)
        return 1
    font = TTFont(str(FONT_OUTPUT))
    cmap = font.getBestCmap() or {}
    ui_dir = REPO_ROOT / "rust" / "crates" / "cm-ui"
    missing: set[str] = set()
    string_lit_re = re.compile(r'"((?:[^"\\]|\\.)*)"')
    for ext in ("*.slint", "*.rs"):
        for path in ui_dir.rglob(ext):
            content = path.read_text(encoding="utf-8", errors="ignore")
            for match in string_lit_re.finditer(content):
                raw = match.group(1)
                for ch in raw:
                    cp = ord(ch)
                    if cp < 0x20 or cp == 0x7F or (0x1F1E6 <= cp <= 0x1F1FF):
                        continue
                    # Skip non-printable or private-use chars
                    if 0xE000 <= cp <= 0xF8FF:
                        continue
                    if cp not in cmap:
                        missing.add(ch)
    if missing:
        sample = "".join(sorted(missing))[:64]
        print(
            f"[subset_font] FAIL: {len(missing)} UI string characters missing from {FONT_OUTPUT.name}: {sample}",
            file=sys.stderr,
        )
        return 1
    size_mb = FONT_OUTPUT.stat().st_size / 1_048_576
    print(
        f"[subset_font] COVERAGE OK: {FONT_OUTPUT.name} ({size_mb:.2f} MiB, {len(cmap)} glyphs) covers 100% of UI strings"
    )
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--build", action="store_true", help="Build subsetted SIL-OFL CJK TTF")
    parser.add_argument(
        "--verify-coverage",
        action="store_true",
        help="Verify every UI string character exists in the bundled font",
    )
    args = parser.parse_args()
    if not args.build and not args.verify_coverage:
        parser.print_help()
        return 2
    if args.build:
        build_font()
    if args.verify_coverage:
        return verify_coverage()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
