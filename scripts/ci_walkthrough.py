#!/usr/bin/env python3
"""Zero-Cheat Android Emulator UI & Functional Walkthrough for Clash Macaron Android.

Runs on an attached Android emulator (e.g. API 34 x86_64 KVM via android-emulator-runner):
  1. Pre-flight screen wake/unlock & clean logcat.
  2. Local HTTP server + `adb reverse` serving a realistic multi-region Clash YAML & `/ping`.
  3. Debug APK install, launch, and debug-only read-only geometry polling.
  4. Real `adb shell input tap` navigation across all 4 tabs + Light/Dark theme toggle with
     non-black rendering, Soft Macaron palette pixel checks, zero clipping, and >4% visual diff.
  5. Real `clash://install-config` deep link import, real VPN consent dialog tap, `:vpn`
     process isolation verification, zero TCP :9090 check, live HTTP proxy loopback through
     Mihomo (`127.0.0.1:7890` -> `200 OK CLASH_MACARON_PROXY_OK`), `:vpn` PSS < 110 MB check,
     Home/relaunch persistence check, and clean disconnect.
  6. Hard logcat crash/ANR/panic/fdsan/JNI-error gate.
"""

from __future__ import annotations

import argparse
import http.server
import io
import json
import os
import re
import shlex
import socketserver
import subprocess
import sys
import threading
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any

from PIL import Image, ImageChops, ImageStat

PACKAGE_NAME = "io.github.nix18.clashmacaron"
MAIN_ACTIVITY = f"{PACKAGE_NAME}/.ClashActivity"
VPN_PROCESS_NAME = f"{PACKAGE_NAME}:vpn"
PROBE_RECEIVER = f"{PACKAGE_NAME}/.WalkthroughProbeReceiver"
PROBE_ACTION = f"{PACKAGE_NAME}.DEBUG_DUMP_GEOMETRY"
GEOMETRY_EXTERNAL_PATH = f"/sdcard/Android/data/{PACKAGE_NAME}/cache/walkthrough_geometry.json"
WINDOW_DUMP_REMOTE_PATH = "/sdcard/window_dump.xml"

LIGHT_BG_RGB = (0xF7, 0xF3, 0xEC)  # Vanilla Oat Patisserie #F7F3EC
DARK_BG_RGB = (0x1F, 0x1C, 0x22)   # Midnight Cocoa #1F1C22

LOCAL_PROXY_HOST_PORT = 17890
MIHOMO_MIXED_PORT = 7890
PING_EXPECTED_BODY = "CLASH_MACARON_PROXY_OK"

SAMPLE_SUBSCRIPTION_YAML = """\
mixed-port: 7890
allow-lan: false
mode: rule
log-level: info
proxies:
  - name: "🇭🇰 Hong Kong 01"
    type: ss
    server: 198.51.100.11
    port: 443
    cipher: aes-128-gcm
    password: ci-walkthrough-hk-password
    udp: true
  - name: "🇯🇵 Tokyo 01"
    type: ss
    server: 198.51.100.12
    port: 443
    cipher: aes-128-gcm
    password: ci-walkthrough-jp-password
    udp: true
  - name: "🇺🇸 Los Angeles 01"
    type: ss
    server: 198.51.100.13
    port: 443
    cipher: aes-128-gcm
    password: ci-walkthrough-us-password
    udp: true
proxy-groups:
  - name: Proxy
    type: select
    proxies:
      - Auto
      - "🇭🇰 Hong Kong 01"
      - "🇯🇵 Tokyo 01"
      - "🇺🇸 Los Angeles 01"
      - DIRECT
  - name: Auto
    type: url-test
    url: http://www.gstatic.com/generate_204
    interval: 300
    proxies:
      - "🇭🇰 Hong Kong 01"
      - "🇯🇵 Tokyo 01"
      - "🇺🇸 Los Angeles 01"
rules:
  - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve
  - DOMAIN-SUFFIX,example.test,DIRECT
  - MATCH,Proxy
"""


def log(msg: str) -> None:
    ts = time.strftime("%H:%M:%S")
    print(f"[walkthrough {ts}] {msg}", flush=True)


class WalkthroughFailure(RuntimeError):
    """Raised when a strict walkthrough assertion fails."""


class LocalTestServer:
    """Real loopback HTTP server serving /sub.yaml and /ping for emulator walkthrough."""

    def __init__(self) -> None:
        self.sub_hits = 0
        self.ping_hits = 0
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                path = urllib.parse.urlsplit(self.path).path
                if path == "/sub.yaml":
                    outer.sub_hits += 1
                    payload = SAMPLE_SUBSCRIPTION_YAML.encode("utf-8")
                    self.send_response(200)
                    # Simulate real-world PHP/panel servers emitting text/html for Clash YAML.
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header(
                        "Subscription-Userinfo",
                        "upload=1073741824; download=2147483648; total=107374182400; expire=1893456000",
                    )
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                elif path == "/ping":
                    outer.ping_hits += 1
                    payload = PING_EXPECTED_BODY.encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "text/plain; charset=utf-8")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                else:
                    self.send_response(404)
                    self.end_headers()

            def log_message(self, fmt: str, *args: Any) -> None:
                log("local-http: " + (fmt % args))

        class ReusableThreadingServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
            daemon_threads = True
            allow_reuse_address = True

        self._server = ReusableThreadingServer(("127.0.0.1", 0), Handler)
        self.port = int(self._server.server_address[1])
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def start(self) -> None:
        self._thread.start()
        log(f"Started local HTTP server on 127.0.0.1:{self.port}")

    def stop(self) -> None:
        self._server.shutdown()
        self._server.server_close()


class AdbClient:
    def __init__(self, serial: str | None = None) -> None:
        self.serial = serial

    def _cmd(self, args: list[str]) -> list[str]:
        base = ["adb"]
        if self.serial:
            base.extend(["-s", self.serial])
        base.extend(args)
        return base

    def run(
        self,
        args: list[str],
        *,
        check: bool = True,
        timeout: float = 30.0,
        text: bool = True,
    ) -> subprocess.CompletedProcess[Any]:
        cmd = self._cmd(args)
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=text,
            timeout=timeout,
            encoding="utf-8" if text else None,
            errors="replace" if text else None,
        )
        if check and proc.returncode != 0:
            stderr = proc.stderr if text else proc.stderr.decode("utf-8", errors="replace")
            stdout = proc.stdout if text else proc.stdout.decode("utf-8", errors="replace")
            raise WalkthroughFailure(
                f"adb command failed ({proc.returncode}): {' '.join(cmd)}\nstdout: {stdout}\nstderr: {stderr}"
            )
        return proc

    def shell(self, *args: str, check: bool = True, timeout: float = 30.0) -> str:
        res = self.run(["shell", *args], check=check, timeout=timeout, text=True)
        return str(res.stdout)

    def exec_out_bytes(self, *args: str, check: bool = True, timeout: float = 30.0) -> bytes:
        res = self.run(["exec-out", *args], check=check, timeout=timeout, text=False)
        return bytes(res.stdout)


def get_display_size(adb: AdbClient) -> tuple[int, int]:
    out = adb.shell("wm", "size")
    matches = re.findall(r"(\d+)x(\d+)", out)
    if not matches:
        raise WalkthroughFailure(f"Unable to parse display size from `wm size`: {out!r}")
    w, h = matches[-1]
    return int(w), int(h)


def preflight_unlock(adb: AdbClient) -> None:
    log("Waiting for Android device & boot completion...")
    adb.run(["wait-for-device"], timeout=120.0)
    deadline = time.monotonic() + 90.0
    while time.monotonic() < deadline:
        booted = adb.shell("getprop", "sys.boot_completed", check=False).strip()
        if booted == "1":
            break
        time.sleep(1.0)
    else:
        raise WalkthroughFailure("Android emulator did not report sys.boot_completed=1 within 90s")

    adb.shell("input", "keyevent", "224", check=False)
    adb.shell("input", "keyevent", "82", check=False)
    adb.shell("wm", "dismiss-keyguard", check=False)
    adb.shell("settings", "put", "global", "stay_on_while_plugged_in", "3", check=False)
    adb.shell("settings", "put", "global", "hide_error_dialogs", "1", check=False)
    adb.shell("settings", "put", "secure", "anr_show_background", "0", check=False)
    adb.shell("am", "broadcast", "-a", "android.intent.action.CLOSE_SYSTEM_DIALOGS", check=False)
    adb.shell("logcat", "-c", check=False)
    log("Pre-flight screen unlock & logcat clear complete")


def dismiss_system_anr_dialogs(adb: AdbClient) -> None:
    """Dismiss any cold-boot AOSP launcher/system ANR dialog that might obscure the app."""
    bounds_re = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")
    for _ in range(3):
        adb.shell("uiautomator", "dump", WINDOW_DUMP_REMOTE_PATH, check=False, timeout=15.0)
        raw = adb.exec_out_bytes("cat", WINDOW_DUMP_REMOTE_PATH, check=False, timeout=10.0)
        xml_text = raw.decode("utf-8", errors="replace").strip()
        if not xml_text or "<hierarchy" not in xml_text:
            return
        try:
            root = ET.fromstring(xml_text)
        except ET.ParseError:
            return
        target: tuple[int, int, int, int] | None = None
        target_label = ""
        for node in root.iter("node"):
            pkg = (node.attrib.get("package") or "").lower()
            res_id = (node.attrib.get("resource-id") or "").lower()
            text = (node.attrib.get("text") or "").strip().lower()
            if pkg == PACKAGE_NAME.lower():
                continue
            if res_id in {"android:id/aerr_close", "android:id/aerr_wait"} or text in {
                "close app",
                "wait",
            }:
                m = bounds_re.fullmatch(node.attrib.get("bounds") or "")
                if m:
                    target = tuple(int(g) for g in m.groups())  # type: ignore[assignment]
                    target_label = text or res_id
                    if res_id == "android:id/aerr_close" or text == "close app":
                        break
        if target is None:
            return
        cx = (target[0] + target[2]) // 2
        cy = (target[1] + target[3]) // 2
        log(f"Dismissing unrelated AOSP system dialog button '{target_label}' at ({cx}, {cy})")
        adb.shell("input", "tap", str(cx), str(cy), check=False)
        time.sleep(0.8)


def dump_geometry(adb: AdbClient) -> dict[str, Any] | None:
    adb.shell(
        "am",
        "broadcast",
        "-a",
        PROBE_ACTION,
        "-n",
        PROBE_RECEIVER,
        check=False,
        timeout=15.0,
    )
    raw = adb.exec_out_bytes("cat", GEOMETRY_EXTERNAL_PATH, check=False, timeout=10.0)
    if not raw.strip():
        raw = adb.exec_out_bytes(
            "run-as",
            PACKAGE_NAME,
            "cat",
            "cache/walkthrough_geometry.json",
            check=False,
            timeout=10.0,
        )
    text = raw.decode("utf-8", errors="replace").strip()
    if not text or not text.startswith("{"):
        return None
    try:
        data = json.loads(text)
    except json.JSONDecodeError:
        return None
    if not isinstance(data, dict) or data.get("error"):
        return None
    return data


def wait_for_geometry(
    adb: AdbClient,
    predicate: Any,
    description: str,
    timeout_secs: float = 20.0,
    poll_interval: float = 0.5,
) -> dict[str, Any]:
    deadline = time.monotonic() + timeout_secs
    last_geo: dict[str, Any] | None = None
    while time.monotonic() < deadline:
        geo = dump_geometry(adb)
        if geo is not None:
            last_geo = geo
            if predicate(geo):
                return geo
        time.sleep(poll_interval)
    raise WalkthroughFailure(
        f"Timed out after {timeout_secs:.1f}s waiting for geometry condition ({description}). "
        f"Last snapshot: {json.dumps(last_geo, ensure_ascii=False) if last_geo else 'None'}"
    )


def element_rect(geo: dict[str, Any], name: str) -> tuple[float, float, float, float]:
    elements = geo.get("elements") or {}
    if name not in elements:
        raise WalkthroughFailure(
            f"Geometry missing element '{name}'. Available keys: {sorted(elements.keys())}"
        )
    el = elements[name]
    x = float(el.get("x", 0.0))
    y = float(el.get("y", 0.0))
    w = float(el.get("width", el.get("w", 0.0)))
    h = float(el.get("height", el.get("h", 0.0)))
    if w <= 0.0 or h <= 0.0:
        raise WalkthroughFailure(f"Element '{name}' has non-positive size: {el}")
    return x, y, w, h


def get_surface_origin_offset(
    adb: AdbClient,
    geo: dict[str, Any],
    display_size: tuple[int, int],
) -> tuple[int, int]:
    """Detect NativeActivity surface top-left offset if the window is inset by system bars."""
    phys_w, phys_h = display_size
    win_w = float(geo.get("window_width_px") or geo.get("window_w") or 0.0)
    win_h = float(geo.get("window_height_px") or geo.get("window_h") or 0.0)
    if win_w <= 0.0 or win_h <= 0.0:
        return 0, 0
    if abs(phys_w - win_w) <= 16.0 and abs(phys_h - win_h) <= 16.0:
        return 0, 0

    # Query `android:id/content` bounds from uiautomator to get exact screen origin of NativeActivity.
    adb.shell("uiautomator", "dump", WINDOW_DUMP_REMOTE_PATH, check=False, timeout=15.0)
    raw = adb.exec_out_bytes("cat", WINDOW_DUMP_REMOTE_PATH, check=False, timeout=10.0)
    xml_text = raw.decode("utf-8", errors="replace").strip()
    bounds_re = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")
    if xml_text and "<hierarchy" in xml_text:
        try:
            root = ET.fromstring(xml_text)
            for node in root.iter("node"):
                if node.attrib.get("resource-id") == "android:id/content":
                    m = bounds_re.fullmatch(node.attrib.get("bounds") or "")
                    if m:
                        x1, y1, x2, y2 = (int(g) for g in m.groups())
                        if abs((y2 - y1) - win_h) <= 24.0:
                            log(
                                f"Detected inset NativeActivity content frame [{x1},{y1}][{x2},{y2}] "
                                f"(window_px={win_w:.0f}x{win_h:.0f}, display={phys_w}x{phys_h})"
                            )
                            return x1, y1
        except ET.ParseError:
            pass
    return 0, 0


def element_tap_coords(
    geo: dict[str, Any],
    name: str,
    display_size: tuple[int, int],
    surface_offset: tuple[int, int] = (0, 0),
) -> tuple[int, int]:
    elements = geo.get("elements") or {}
    el = elements.get(name) or {}
    x, y, w, h = element_rect(geo, name)
    cx = float(el.get("center_x", x + w * 0.5))
    cy = float(el.get("center_y", y + h * 0.5))

    phys_w, phys_h = display_size
    win_w = float(geo.get("window_width_px") or geo.get("window_w") or 0.0)
    win_h = float(geo.get("window_height_px") or geo.get("window_h") or 0.0)
    scale = float(geo.get("scale_factor") or 1.0)

    # `cm-ui` exports physical pixels (`window_width_px`, `center_x`, `center_y`).
    # Keep a fallback ratio only if logical pixels are ever reported.
    if "window_width_px" in geo and win_w > 0.0 and win_h > 0.0:
        sx = 1.0
        sy = 1.0
    elif win_w > 0.0 and win_h > 0.0:
        if scale > 1.05 and abs(win_w * scale - phys_w) < abs(win_w - phys_w):
            sx = scale
            sy = scale
        else:
            sx = phys_w / win_w if abs(win_w - phys_w) > 8 else 1.0
            sy = phys_h / win_h if abs(win_h - phys_h) > 8 else 1.0
    else:
        sx = 1.0
        sy = 1.0

    off_x, off_y = surface_offset
    tap_x = max(1, min(phys_w - 1, int(round(cx * sx)) + off_x))
    tap_y = max(1, min(phys_h - 1, int(round(cy * sy)) + off_y))
    return tap_x, tap_y


def real_tap_element(
    adb: AdbClient,
    geo: dict[str, Any],
    name: str,
    display_size: tuple[int, int],
    surface_offset: tuple[int, int] = (0, 0),
) -> None:
    tx, ty = element_tap_coords(geo, name, display_size, surface_offset)
    log(f"Real tap '{name}' at ({tx}, {ty})")
    adb.shell("input", "tap", str(tx), str(ty))


def capture_screenshot(adb: AdbClient, out_path: Path) -> Image.Image:
    png_bytes = adb.exec_out_bytes("screencap", "-p", timeout=20.0)
    if not png_bytes.startswith(b"\x89PNG\r\n\x1a\n"):
        raise WalkthroughFailure(
            f"screencap did not return valid PNG bytes (got {len(png_bytes)} bytes)"
        )
    out_path.write_bytes(png_bytes)
    img = Image.open(io.BytesIO(png_bytes)).convert("RGB")
    log(f"Captured {out_path.name} ({img.width}x{img.height})")
    return img


def _image_pixels(img: Image.Image) -> list[tuple[int, int, int]]:
    if hasattr(img, "get_flattened_data"):
        return list(img.get_flattened_data())
    return list(img.getdata())


def assert_non_black(img: Image.Image, label: str) -> None:
    small = img.resize((270, 540), Image.Resampling.BILINEAR)
    pixels = _image_pixels(small)
    non_black = sum(1 for (r, g, b) in pixels if max(r, g, b) > 18)
    ratio = non_black / max(1, len(pixels))
    gray_std = ImageStat.Stat(small.convert("L")).stddev[0]
    log(f"  visual[{label}]: non_black_ratio={ratio:.3f}, luma_stddev={gray_std:.2f}")
    if ratio <= 0.30 or gray_std <= 10.0:
        raise WalkthroughFailure(
            f"Screen '{label}' appears black/blank (non_black_ratio={ratio:.3f}, stddev={gray_std:.2f})"
        )


def assert_palette_pixels(
    img: Image.Image,
    target_rgb: tuple[int, int, int],
    label: str,
    *,
    tolerance: int = 18,
    min_ratio: float = 0.05,
) -> None:
    small = img.resize((270, 540), Image.Resampling.BILINEAR)
    tr, tg, tb = target_rgb
    pixels = _image_pixels(small)
    matched = sum(
        1
        for (r, g, b) in pixels
        if abs(r - tr) <= tolerance and abs(g - tg) <= tolerance and abs(b - tb) <= tolerance
    )
    ratio = matched / max(1, len(pixels))
    hex_col = f"#{tr:02X}{tg:02X}{tb:02X}"
    log(f"  palette[{label}]: {hex_col} match_ratio={ratio:.3f} (min={min_ratio:.3f})")
    if ratio < min_ratio:
        raise WalkthroughFailure(
            f"Screen '{label}' missing expected Macaron palette {hex_col}: "
            f"matched {ratio:.3%}, expected >= {min_ratio:.3%}"
        )


def assert_visual_diff(
    img_a: Image.Image,
    img_b: Image.Image,
    label_a: str,
    label_b: str,
    *,
    min_diff_ratio: float = 0.04,
) -> float:
    sa = img_a.resize((270, 540), Image.Resampling.BILINEAR)
    sb = img_b.resize((270, 540), Image.Resampling.BILINEAR)
    diff = ImageChops.difference(sa, sb)
    pixels = _image_pixels(diff)
    changed = sum(1 for (r, g, b) in pixels if max(r, g, b) > 12)
    ratio = changed / max(1, len(pixels))
    log(f"  diff[{label_a} vs {label_b}]: {ratio:.3%} (min={min_diff_ratio:.1%})")
    if ratio <= min_diff_ratio:
        raise WalkthroughFailure(
            f"Pairwise pixel diff between {label_a} and {label_b} too small: "
            f"{ratio:.3%} <= {min_diff_ratio:.1%}"
        )
    return ratio


def assert_no_element_clipping(geo: dict[str, Any], label: str) -> None:
    win_w = float(geo.get("window_width_px") or geo.get("window_w") or 0.0)
    win_h = float(geo.get("window_height_px") or geo.get("window_h") or 0.0)
    elements = geo.get("elements") or {}
    if win_w <= 0 or win_h <= 0:
        return
    violations: list[str] = []
    checked = 0
    for name, el in elements.items():
        if not el.get("visible", True):
            continue
        x = float(el.get("x", 0.0))
        y = float(el.get("y", 0.0))
        w = float(el.get("width", el.get("w", 0.0)))
        h = float(el.get("height", el.get("h", 0.0)))
        if w <= 0 or h <= 0:
            continue
        checked += 1
        if x < -2.0 or y < -2.0 or (x + w) > (win_w + 2.0) or (y + h) > (win_h + 2.0):
            violations.append(
                f"{name}=({x:.1f},{y:.1f},{w:.1f}x{h:.1f}) outside ({win_w:.1f}x{win_h:.1f})"
            )
    if violations:
        raise WalkthroughFailure(
            f"Element clipping detected on '{label}': {'; '.join(violations)}"
        )
    # Guard against bottom-bar vertical collapse/floating regression on any viewport.
    tab_home = elements.get("tab_home") or {}
    if tab_home.get("visible", True):
        tab_cy = float(tab_home.get("center_y", 0.0))
        if tab_cy < win_h * 0.80:
            raise WalkthroughFailure(
                f"Bottom nav bar floated upward on '{label}': tab_home.center_y={tab_cy:.1f} "
                f"< 80% of window height ({win_h:.1f})"
            )
    log(f"  geometry[{label}]: zero element clipping across {checked} visible elements")


def try_accept_vpn_consent_dialog(adb: AdbClient) -> bool:
    """Inspect Android UI hierarchy via uiautomator and real-tap VPN consent OK/Allow button."""
    adb.shell("uiautomator", "dump", WINDOW_DUMP_REMOTE_PATH, check=False, timeout=15.0)
    raw = adb.exec_out_bytes("cat", WINDOW_DUMP_REMOTE_PATH, check=False, timeout=10.0)
    xml_text = raw.decode("utf-8", errors="replace").strip()
    if not xml_text or "<hierarchy" not in xml_text:
        return False
    try:
        root = ET.fromstring(xml_text)
    except ET.ParseError:
        return False

    positive_labels = {"ok", "allow", "accept", "确定", "允许", "許可", "はい"}
    bounds_re = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")

    # Check if this is actually a system dialog (com.android.vpndialogs / permissioncontroller / android)
    candidate_bounds: tuple[int, int, int, int] | None = None
    for node in root.iter("node"):
        pkg = (node.attrib.get("package") or "").lower()
        res_id = (node.attrib.get("resource-id") or "").lower()
        text = (node.attrib.get("text") or "").strip().lower()
        desc = (node.attrib.get("content-desc") or "").strip().lower()
        clickable = (node.attrib.get("clickable") or "").lower() == "true"
        bounds_str = node.attrib.get("bounds") or ""

        if pkg == PACKAGE_NAME.lower():
            continue
        is_positive = (
            res_id == "android:id/button1"
            or text in positive_labels
            or desc in positive_labels
        )
        if not is_positive:
            continue
        if not clickable and res_id != "android:id/button1":
            continue
        m = bounds_re.fullmatch(bounds_str)
        if m:
            candidate_bounds = tuple(int(g) for g in m.groups())  # type: ignore[assignment]
            if res_id == "android:id/button1" or "vpndialog" in pkg:
                break

    if candidate_bounds is None:
        return False

    x1, y1, x2, y2 = candidate_bounds
    cx = (x1 + x2) // 2
    cy = (y1 + y2) // 2
    log(f"Detected Android VPN consent dialog button at bounds {candidate_bounds}; real-tapping ({cx}, {cy})")
    adb.shell("input", "tap", str(cx), str(cy))
    return True


def get_process_pids(adb: AdbClient) -> dict[str, int]:
    ps_out = adb.shell("ps", "-A")
    pids: dict[str, int] = {}
    for line in ps_out.splitlines():
        parts = line.split()
        if len(parts) < 2:
            continue
        name = parts[-1]
        if name in (PACKAGE_NAME, VPN_PROCESS_NAME):
            for token in parts[1:4]:
                if token.isdigit():
                    pids[name] = int(token)
                    break
    return pids


def assert_port_9090_not_listening(adb: AdbClient) -> None:
    # Check both ss/netstat and /proc/net/tcp* (port 9090 == 0x2382, state 0A == TCP_LISTEN).
    # Pass a single command string to `adb shell` so Android's /system/bin/sh executes it intact.
    sock_out = adb.shell(
        "ss -tln 2>/dev/null || netstat -tln 2>/dev/null || true", check=False
    )
    proc_out = adb.shell(
        "cat /proc/net/tcp /proc/net/tcp6 2>/dev/null || true", check=False
    )

    has_sock_evidence = any(
        marker in sock_out for marker in ("LISTEN", "Local Address", "State")
    )
    has_proc_evidence = any(
        marker in proc_out for marker in ("local_address", "rem_address")
    )
    if not (has_sock_evidence or has_proc_evidence):
        raise WalkthroughFailure(
            "Unable to collect non-empty socket table evidence for TCP :9090 check "
            f"(sock_out={sock_out!r}, proc_out={proc_out!r})"
        )

    for line in sock_out.splitlines():
        if re.search(r":9090\b", line):
            raise WalkthroughFailure(f"Security violation: TCP port 9090 is listening!\n{line}")

    for line in proc_out.splitlines():
        cols = line.split()
        if len(cols) >= 4:
            local_addr = cols[1]
            state = cols[3].upper()
            if state == "0A" and local_addr.upper().endswith(":2382"):
                raise WalkthroughFailure(
                    f"Security violation: /proc/net/tcp* shows TCP :9090 LISTEN!\n{line}"
                )
    log(
        "IPC security verified: TCP port 9090 is NOT listening "
        f"(evidence: ss/netstat={has_sock_evidence}, proc_tcp={has_proc_evidence})"
    )


def verify_proxy_loopback(adb: AdbClient, server: LocalTestServer) -> None:
    adb.run(["forward", f"tcp:{LOCAL_PROXY_HOST_PORT}", f"tcp:{MIHOMO_MIXED_PORT}"])
    proxy_handler = urllib.request.ProxyHandler(
        {"http": f"http://127.0.0.1:{LOCAL_PROXY_HOST_PORT}"}
    )
    opener = urllib.request.build_opener(proxy_handler)
    target_url = f"http://127.0.0.1:{server.port}/ping"

    last_err: Exception | None = None
    hits_before = server.ping_hits
    deadline = time.monotonic() + 12.0
    while time.monotonic() < deadline:
        try:
            # Keep default Host header matching `127.0.0.1:<port>`: Mihomo's
            # `removeExtraHTTPHostPort` sets `req.URL.Host = req.Host`, so overriding
            # Host with an unresolvable domain would divert dialing away from loopback.
            req = urllib.request.Request(target_url)
            with opener.open(req, timeout=4.0) as resp:
                status = resp.status
                body = resp.read().decode("utf-8", errors="replace").strip()
            if status == 200 and PING_EXPECTED_BODY in body and server.ping_hits > hits_before:
                log(
                    f"Real Mihomo :vpn proxy loopback PASS: HTTP {status}, body={body!r} "
                    f"(via 127.0.0.1:{MIHOMO_MIXED_PORT} -> 127.0.0.1:{server.port}/ping)"
                )
                return
            last_err = RuntimeError(f"unexpected response: status={status}, body={body!r}")
        except Exception as err:  # noqa: BLE001
            last_err = err
        time.sleep(0.75)

    raise WalkthroughFailure(
        f"Failed real HTTP loopback via Mihomo mixed proxy 127.0.0.1:{MIHOMO_MIXED_PORT}: {last_err}"
    )


def verify_vpn_meminfo(adb: AdbClient, out_dir: Path, max_pss_mb: float) -> float:
    mem_text = adb.shell("dumpsys", "meminfo", VPN_PROCESS_NAME)
    mem_file = out_dir / "meminfo_vpn.txt"
    mem_file.write_text(mem_text, encoding="utf-8")

    # Match `TOTAL PSS:   34567` or `TOTAL   34567` (values in KiB)
    m = re.search(r"TOTAL\s+PSS:\s+(\d+)", mem_text)
    if not m:
        m = re.search(r"^\s*TOTAL\s+(\d+)\s+", mem_text, flags=re.MULTILINE)
    if not m:
        raise WalkthroughFailure(
            f"Could not parse TOTAL PSS from `dumpsys meminfo {VPN_PROCESS_NAME}`"
        )
    pss_kb = int(m.group(1))
    pss_mb = pss_kb / 1024.0
    log(f":vpn memory footprint: Total PSS = {pss_mb:.2f} MB ({pss_kb} KB, budget < {max_pss_mb:.1f} MB)")
    if pss_mb >= max_pss_mb:
        raise WalkthroughFailure(
            f":vpn Total PSS {pss_mb:.2f} MB exceeded budget {max_pss_mb:.1f} MB"
        )
    return pss_mb


_THREADTIME_RE = re.compile(
    r"^\d{2}-\d{2}\s+\d{2}:\d{2}:\d{2}\.\d+\s+(\d+)\s+(\d+)\s+[VDIWEFA]\s+([^:]+):"
)
_PID_REF_RE = re.compile(r"\bpid[:=\s]+(\d+)\b", re.IGNORECASE)
_START_PROC_RE = re.compile(
    rf"Start proc (\d+):{re.escape(PACKAGE_NAME)}(?::[^\s/]+)?/"
)
_PROCESS_PID_RE = re.compile(
    rf"Process:\s*{re.escape(PACKAGE_NAME)}(?::[^\s,]+)?,\s*PID:\s*(\d+)"
)
_TOMBSTONE_PID_RE = re.compile(
    rf"\bpid:\s*(\d+),.*>>>\s*{re.escape(PACKAGE_NAME)}(?::[^\s<]+)?\s*<<<"
)
_OUR_APP_TAGS_LOWER = frozenset(
    {
        "clashmacaron",
        "clashvpnservice",
        "clashactivity",
        "nativebridge",
        "walkthroughprobe",
        "cm-android",
        "cm-core",
        "cm-ui",
    }
)
_OUR_MARKERS_LOWER = (
    PACKAGE_NAME.lower(),
    "clashmacaron",
    "macaron:vpn",
    "clashvpnservice",
    "libclash_macaron",
    "libclash",
)


def _parse_threadtime(line: str) -> tuple[int | None, int | None, str]:
    m = _THREADTIME_RE.match(line)
    if not m:
        return None, None, ""
    return int(m.group(1)), int(m.group(2)), m.group(3).strip()


def _line_references_our_app(line: str, our_pids: set[int]) -> bool:
    lower = line.lower()
    if any(marker in lower for marker in _OUR_MARKERS_LOWER):
        return True
    if our_pids:
        for m in _PID_REF_RE.finditer(line):
            if int(m.group(1)) in our_pids:
                return True
    return False


def _is_aosp_vpndialogs_appops_noise(
    lines: list[str],
    parsed: list[tuple[int | None, int | None, str]],
    idx: int,
    our_pids: set[int],
) -> bool:
    """Ignore known AOSP 14 framework bug where system_server AppOps logs a
    SecurityException while com.android.vpndialogs checks Vpn.isVpnPreConsented."""
    line_pid, line_tid, tag = parsed[idx]
    if line_pid is None or line_pid in our_pids or tag != "AppOps":
        return False
    if f'Specified package "{PACKAGE_NAME}" under uid ' not in lines[idx]:
        return False
    end = min(len(lines), idx + 25)
    for j in range(idx + 1, end):
        cand_pid, cand_tid, cand_tag = parsed[j]
        if cand_pid == line_pid and cand_tid == line_tid and cand_tag == "AppOps":
            if (
                "com.android.server.connectivity.Vpn.isVpnPreConsented" in lines[j]
                or "com.android.server.VpnManagerService.prepareVpn" in lines[j]
            ):
                return True
    return False


def dump_and_check_logcat(
    adb: AdbClient,
    out_dir: Path,
    known_pids: set[int] | None = None,
) -> None:
    logcat_text = adb.shell("logcat", "-d", "-v", "threadtime", check=False, timeout=30.0)
    logcat_path = out_dir / "logcat.txt"
    logcat_path.write_text(logcat_text, encoding="utf-8")
    lines = logcat_text.splitlines()
    log(f"Saved {logcat_path} ({len(lines)} lines)")

    parsed = [_parse_threadtime(line) for line in lines]
    our_pids: set[int] = set(known_pids or ())
    for line, (pid, _tid, tag) in zip(lines, parsed):
        if pid is not None and tag.lower() in _OUR_APP_TAGS_LOWER:
            our_pids.add(pid)
        for rx in (_START_PROC_RE, _PROCESS_PID_RE, _TOMBSTONE_PID_RE):
            m = rx.search(line)
            if m:
                our_pids.add(int(m.group(1)))

    log(f"Scoped logcat crash gate for {PACKAGE_NAME} (tracked PIDs: {sorted(our_pids)})")

    fatal_patterns = [
        "JNI DETECTED ERROR",
        "JNI ERROR",
        "FATAL EXCEPTION",
        "Fatal signal",
        "ANR in",
        "panicked at",
        "SIGSEGV",
        "SIGABRT",
        "fdsan",
        "SecurityException",
    ]

    hits: list[str] = []
    ignored_external = 0
    for idx, line in enumerate(lines):
        matched_pat: str | None = None
        for pat in fatal_patterns:
            if pat in line:
                matched_pat = pat
                break
        if matched_pat is None:
            continue

        line_pid, line_tid, _tag = parsed[idx]

        # ANR lines from ActivityManager name the target package directly on the ANR line.
        if matched_pat == "ANR in":
            lower = line.lower()
            if PACKAGE_NAME.lower() in lower or "clashmacaron" in lower:
                hits.append(f"L{idx + 1} [{matched_pat}]: {line}")
            else:
                ignored_external += 1
            continue

        # Known benign AOSP 14 system_server AppOps noise triggered inside VpnDialogs.
        if matched_pat == "SecurityException" and _is_aosp_vpndialogs_appops_noise(
            lines, parsed, idx, our_pids
        ):
            ignored_external += 1
            continue

        # Direct ownership: emitted by our UI/:vpn PID or explicitly names our package/libs/tags.
        if (line_pid is not None and line_pid in our_pids) or _line_references_our_app(
            line, our_pids
        ):
            hits.append(f"L{idx + 1} [{matched_pat}]: {line}")
            continue

        # Block context: inspect surrounding +/-10 lines belonging to the same thread/block
        # (prevents unrelated GMS crashes interleaved with normal app logs from flaking CI,
        # while always catching DEBUG tombstones, AndroidRuntime stacks, fdsan, and SIGABRT).
        start = max(0, idx - 10)
        end = min(len(lines), idx + 11)
        block_matches_ours = False
        for j in range(start, end):
            cand_pid, cand_tid, _cand_tag = parsed[j]
            same_thread_or_continuation = (
                line_pid is None
                or cand_pid is None
                or (cand_pid == line_pid and cand_tid == line_tid)
            )
            if same_thread_or_continuation and _line_references_our_app(lines[j], our_pids):
                block_matches_ours = True
                break

        if block_matches_ours:
            hits.append(f"L{idx + 1} [{matched_pat}]: {line}")
        else:
            ignored_external += 1

    if hits:
        sample = "\n".join(hits[:20])
        raise WalkthroughFailure(
            f"Hard Logcat Crash/ANR/Panic/FDSAN Gate FAILED ({len(hits)} app-scoped matches):\n{sample}"
        )
    log(
        "Hard Logcat Crash/ANR/Panic/FDSAN Gate PASSED "
        f"(0 app-scoped fatal issues; ignored {ignored_external} unrelated system/GMS lines)"
    )


def run_walkthrough(apk_path: Path, out_dir: Path, serial: str | None, max_pss_mb: float) -> None:
    if not apk_path.is_file():
        raise WalkthroughFailure(f"Debug APK not found: {apk_path}")

    out_dir.mkdir(parents=True, exist_ok=True)
    adb = AdbClient(serial=serial)
    server = LocalTestServer()
    server.start()

    walkthrough_error: Exception | None = None
    known_pids: set[int] = set()
    try:
        preflight_unlock(adb)
        display_size = get_display_size(adb)
        log(f"Emulator physical display size: {display_size[0]}x{display_size[1]}")

        adb.run(["reverse", f"tcp:{server.port}", f"tcp:{server.port}"])
        log(f"Configured adb reverse tcp:{server.port} -> tcp:{server.port}")

        log(f"Installing {apk_path} ...")
        adb.run(["install", "-r", "-g", str(apk_path)], timeout=120.0)

        log(f"Launching {MAIN_ACTIVITY} ...")
        adb.shell("am", "start", "-W", "-n", MAIN_ACTIVITY, timeout=30.0)
        dismiss_system_anr_dialogs(adb)

        # Wait for first rendered Slint frame via debug read-only geometry probe
        geo_home = wait_for_geometry(
            adb,
            lambda g: float(
                (g.get("elements") or {})
                .get("tab_home", {})
                .get("width", (g.get("elements") or {}).get("tab_home", {}).get("w", 0.0))
            )
            > 0.0,
            "initial frame with elements.tab_home.width > 0",
            timeout_secs=25.0,
        )
        (out_dir / "walkthrough_geometry.json").write_text(
            json.dumps(geo_home, indent=2, ensure_ascii=False), encoding="utf-8"
        )
        known_pids.update(get_process_pids(adb).values())
        surface_offset = get_surface_origin_offset(adb, geo_home, display_size)
        time.sleep(0.8)

        # ---- Step 1: Home Light Visual & Clipping Gate ----
        img_home_light = capture_screenshot(adb, out_dir / "step_01_home_light.png")
        assert_non_black(img_home_light, "step_01_home_light")
        assert_palette_pixels(img_home_light, LIGHT_BG_RGB, "step_01_home_light")
        assert_no_element_clipping(geo_home, "step_01_home_light")

        # ---- Step 2: Tap Proxies Tab ----
        real_tap_element(adb, geo_home, "tab_proxies", display_size, surface_offset)
        geo_proxies = wait_for_geometry(
            adb, lambda g: g.get("active_tab") == 1, "active_tab == 1 (Proxies)", timeout_secs=10.0
        )
        time.sleep(0.5)
        img_proxies = capture_screenshot(adb, out_dir / "step_02_proxies.png")
        assert_non_black(img_proxies, "step_02_proxies")
        assert_visual_diff(img_home_light, img_proxies, "step_01_home_light", "step_02_proxies")

        # ---- Step 3: Tap Profiles Tab ----
        real_tap_element(adb, geo_proxies, "tab_profiles", display_size, surface_offset)
        geo_profiles = wait_for_geometry(
            adb, lambda g: g.get("active_tab") == 2, "active_tab == 2 (Profiles)", timeout_secs=10.0
        )
        time.sleep(0.5)
        img_profiles = capture_screenshot(adb, out_dir / "step_03_profiles.png")
        assert_non_black(img_profiles, "step_03_profiles")
        assert_visual_diff(img_proxies, img_profiles, "step_02_proxies", "step_03_profiles")

        # ---- Step 4: Tap Settings Tab ----
        real_tap_element(adb, geo_profiles, "tab_settings", display_size, surface_offset)
        geo_settings = wait_for_geometry(
            adb, lambda g: g.get("active_tab") == 3, "active_tab == 3 (Settings)", timeout_secs=10.0
        )
        time.sleep(0.5)
        img_settings = capture_screenshot(adb, out_dir / "step_04_settings.png")
        assert_non_black(img_settings, "step_04_settings")
        assert_visual_diff(img_profiles, img_settings, "step_03_profiles", "step_04_settings")

        # ---- Step 5: Return to Home & Toggle Dark Mode ----
        real_tap_element(adb, geo_settings, "tab_home", display_size, surface_offset)
        geo_home_again = wait_for_geometry(
            adb, lambda g: g.get("active_tab") == 0, "active_tab == 0 (Home)", timeout_secs=10.0
        )
        time.sleep(0.4)
        real_tap_element(adb, geo_home_again, "btn_theme_toggle", display_size, surface_offset)
        geo_dark = wait_for_geometry(
            adb, lambda g: g.get("is_dark") is True, "is_dark == true", timeout_secs=10.0
        )
        time.sleep(0.6)
        img_home_dark = capture_screenshot(adb, out_dir / "step_05_home_dark.png")
        assert_non_black(img_home_dark, "step_05_home_dark")
        assert_palette_pixels(img_home_dark, DARK_BG_RGB, "step_05_home_dark")
        assert_visual_diff(
            img_home_light,
            img_home_dark,
            "step_01_home_light",
            "step_05_home_dark",
            min_diff_ratio=0.15,
        )

        # Toggle back to Light Mode
        real_tap_element(adb, geo_dark, "btn_theme_toggle", display_size, surface_offset)
        wait_for_geometry(
            adb, lambda g: g.get("is_dark") is False, "is_dark == false", timeout_secs=10.0
        )
        time.sleep(0.4)

        # ---- Step 6: Real clash:// Deep Link Subscription Import ----
        encoded_sub_url = urllib.parse.quote(f"http://127.0.0.1:{server.port}/sub.yaml", safe="")
        deep_link = (
            f"clash://install-config?url={encoded_sub_url}"
            "&name=CI-Demo-Long-Subscription-Name-Overflow-Check"
        )
        log(f"Sending real deep link intent: {deep_link}")
        am_out = adb.shell(
            f"am start -a android.intent.action.VIEW -d {shlex.quote(deep_link)} -p {shlex.quote(PACKAGE_NAME)}"
        )
        if "Error:" in am_out:
            raise WalkthroughFailure(f"am start deep link failed:\n{am_out}")

        geo_imported = wait_for_geometry(
            adb,
            lambda g: int(g.get("profile_count", 0)) >= 1 and int(g.get("group_count", 0)) >= 1,
            "profile_count >= 1 and group_count >= 1 after deep link import",
            timeout_secs=20.0,
        )
        time.sleep(0.5)
        img_after_import = capture_screenshot(adb, out_dir / "step_06_after_import.png")
        assert_non_black(img_after_import, "step_06_after_import")
        assert_no_element_clipping(geo_imported, "step_06_after_import")
        log(
            f"Deep link import succeeded (profiles={geo_imported.get('profile_count')}, "
            f"groups={geo_imported.get('group_count')}, server_sub_hits={server.sub_hits})"
        )

        # Inspect loaded Proxies tab screenshot (uniform badges & delay pills) then return Home
        real_tap_element(adb, geo_imported, "tab_proxies", display_size, surface_offset)
        geo_proxies_loaded = wait_for_geometry(
            adb,
            lambda g: g.get("active_tab") == 1,
            "active_tab == 1 (Proxies after import)",
            timeout_secs=10.0,
        )
        time.sleep(0.5)
        img_proxies_loaded = capture_screenshot(adb, out_dir / "step_06b_proxies_loaded.png")
        assert_non_black(img_proxies_loaded, "step_06b_proxies_loaded")
        real_tap_element(adb, geo_proxies_loaded, "tab_home", display_size, surface_offset)
        geo_imported = wait_for_geometry(
            adb,
            lambda g: g.get("active_tab") == 0,
            "active_tab == 0 (Home before connect)",
            timeout_secs=10.0,
        )
        time.sleep(0.4)

        # ---- Step 7: Connect VPN via Real Tap + Real System VPN Consent ----
        # Dismiss any visible import NoticeBanner via its real `×` close button before
        # tapping btn_connect so auto-dismissal cannot race and shift layout mid-tap.
        geo_before_connect = dump_geometry(adb) or geo_imported
        if geo_before_connect.get("notice_visible"):
            dismiss_el = (geo_before_connect.get("elements") or {}).get("btn_dismiss_notice") or {}
            dismiss_w = float(dismiss_el.get("width", dismiss_el.get("w", 0.0)))
            dismiss_h = float(dismiss_el.get("height", dismiss_el.get("h", 0.0)))
            if dismiss_el.get("visible") and dismiss_w > 0.0 and dismiss_h > 0.0:
                log("Dismissing visible import NoticeBanner via real tap on btn_dismiss_notice")
                real_tap_element(
                    adb, geo_before_connect, "btn_dismiss_notice", display_size, surface_offset
                )
                geo_before_connect = wait_for_geometry(
                    adb,
                    lambda g: not g.get("notice_visible"),
                    "notice_visible == false after dismissing NoticeBanner",
                    timeout_secs=8.0,
                )
        real_tap_element(adb, geo_before_connect, "btn_connect", display_size, surface_offset)

        vpn_deadline = time.monotonic() + 25.0
        consent_tapped = False
        geo_running: dict[str, Any] | None = None
        while time.monotonic() < vpn_deadline:
            geo_now = dump_geometry(adb)
            if geo_now is not None and geo_now.get("vpn_running") is True:
                geo_running = geo_now
                break
            if not consent_tapped:
                if try_accept_vpn_consent_dialog(adb):
                    consent_tapped = True
                    time.sleep(1.0)
                    continue
            time.sleep(0.6)

        if geo_running is None:
            # Capture failure screenshot for diagnostics
            try:
                capture_screenshot(adb, out_dir / "failure_vpn_connect.png")
            except Exception:  # noqa: BLE001
                pass
            raise WalkthroughFailure("VPN did not reach vpn_running == true within 25s")
        (out_dir / "walkthrough_geometry.json").write_text(
            json.dumps(geo_running, indent=2, ensure_ascii=False), encoding="utf-8"
        )
        log("VPN reached vpn_running == true!")

        # Verify dual-process isolation
        pids = get_process_pids(adb)
        known_pids.update(pids.values())
        log(f"Running processes: {pids}")
        if PACKAGE_NAME not in pids or VPN_PROCESS_NAME not in pids:
            raise WalkthroughFailure(
                f"Expected both {PACKAGE_NAME} and {VPN_PROCESS_NAME} running, found: {pids}"
            )
        vpn_pid_before = pids[VPN_PROCESS_NAME]

        # Verify zero TCP :9090 exposure
        assert_port_9090_not_listening(adb)

        # Verify real traffic through Mihomo :vpn local mixed proxy
        verify_proxy_loopback(adb, server)

        # Record & enforce :vpn memory budget
        verify_vpn_meminfo(adb, out_dir, max_pss_mb=max_pss_mb)

        # Verify persistent live-speed + 3-mode notification in Android status bar
        notif_dump = adb.shell("dumpsys", "notification", "--noredact", check=False, timeout=15.0)
        if PACKAGE_NAME not in notif_dump:
            notif_dump = adb.shell("dumpsys", "notification", check=False, timeout=15.0)
        (out_dir / "dumpsys_notification.txt").write_text(notif_dump, encoding="utf-8")
        if PACKAGE_NAME in notif_dump:
            log("Verified active VPN foreground notification entry in dumpsys notification")
        else:
            log("Warning: dumpsys notification did not list package (may be redacted on ROM)")

        # Background / Relaunch Persistence Test (Home -> Relaunch + Cold UI Process Kill -> Relaunch)
        for cycle in (1, 2):
            log(f"Persistence check cycle {cycle}/2: Home -> Relaunch")
            adb.shell("input", "keyevent", "3")
            time.sleep(1.2)
            adb.shell("am", "start", "-W", "-n", MAIN_ACTIVITY, timeout=20.0)
            time.sleep(1.0)
            geo_reopen = wait_for_geometry(
                adb,
                lambda g: g.get("vpn_running") is True,
                f"vpn_running == true after relaunch cycle {cycle}",
                timeout_secs=10.0,
            )
            pids_after = get_process_pids(adb)
            known_pids.update(pids_after.values())
            vpn_pid_after = pids_after.get(VPN_PROCESS_NAME)
            if vpn_pid_after != vpn_pid_before:
                raise WalkthroughFailure(
                    f":vpn PID changed across UI relaunch cycle {cycle}: {vpn_pid_before} -> {vpn_pid_after}"
                )
            reopen_img = capture_screenshot(adb, out_dir / f"step_relaunch_{cycle}.png")
            assert_non_black(reopen_img, f"step_relaunch_{cycle}")
            geo_running = geo_reopen

        # True Cold UI Process Kill + Reopen check (:vpn survives & UI reattaches as Connected)
        pids_pre_kill = get_process_pids(adb)
        ui_pid_before = pids_pre_kill.get(PACKAGE_NAME)
        if ui_pid_before:
            log(f"Cold-kill UI process PID {ui_pid_before} (keeping :vpn PID {vpn_pid_before} alive)")
            adb.shell("run-as", PACKAGE_NAME, "kill", "-9", str(ui_pid_before), check=False)
            time.sleep(1.2)
            adb.shell("am", "start", "-W", "-n", MAIN_ACTIVITY, timeout=20.0)
            time.sleep(1.0)
            geo_cold_reopen = wait_for_geometry(
                adb,
                lambda g: g.get("vpn_running") is True,
                "vpn_running == true after cold UI process kill and reopen",
                timeout_secs=15.0,
            )
            pids_post_kill = get_process_pids(adb)
            known_pids.update(pids_post_kill.values())
            if pids_post_kill.get(VPN_PROCESS_NAME) != vpn_pid_before:
                raise WalkthroughFailure(
                    f":vpn PID changed across cold UI kill: {vpn_pid_before} -> {pids_post_kill.get(VPN_PROCESS_NAME)}"
                )
            cold_img = capture_screenshot(adb, out_dir / "step_cold_reopen_connected.png")
            assert_non_black(cold_img, "step_cold_reopen_connected")
            geo_running = geo_cold_reopen
            log("Cold UI process kill + reopen persistence gate PASSED (vpn_running == true)!")

        # ---- Step 8: Clean Disconnect via Real Tap ----
        geo_before_disconnect = dump_geometry(adb) or geo_running
        real_tap_element(adb, geo_before_disconnect, "btn_connect", display_size, surface_offset)
        geo_stopped = wait_for_geometry(
            adb,
            lambda g: g.get("vpn_running") is False,
            "vpn_running == false after disconnect",
            timeout_secs=15.0,
        )
        time.sleep(0.6)
        img_stopped = capture_screenshot(adb, out_dir / "step_07_stopped.png")
        assert_non_black(img_stopped, "step_07_stopped")
        (out_dir / "walkthrough_geometry.json").write_text(
            json.dumps(geo_stopped, indent=2, ensure_ascii=False), encoding="utf-8"
        )
        log("VPN cleanly disconnected and UI verified")
    except Exception as err:  # noqa: BLE001
        walkthrough_error = err
        log(f"WALKTHROUGH STEP ERROR: {err}")
    finally:
        # Always clean up port forwards & local server, and ALWAYS dump logcat
        adb.run(["forward", "--remove", f"tcp:{LOCAL_PROXY_HOST_PORT}"], check=False)
        adb.run(["reverse", "--remove", f"tcp:{server.port}"], check=False)
        server.stop()

    # Run hard logcat gate regardless of prior status so logcat.txt is always uploaded
    logcat_error: Exception | None = None
    try:
        dump_and_check_logcat(adb, out_dir, known_pids)
    except Exception as err:  # noqa: BLE001
        logcat_error = err
        log(f"LOGCAT GATE ERROR: {err}")

    if walkthrough_error is not None:
        raise walkthrough_error
    if logcat_error is not None:
        raise logcat_error

    log("ALL ZERO-CHEAT EMULATOR WALKTHROUGH GATES PASSED!")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Zero-Cheat Android Emulator UI & Functional Walkthrough for Clash Macaron"
    )
    parser.add_argument(
        "--apk",
        type=Path,
        default=Path("android/app/build/outputs/apk/debug/app-x86_64-debug.apk"),
        help="Path to the x86_64 debug APK",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("ci-artifacts"),
        help="Directory to write screenshots, geometry snapshot, meminfo, and logcat",
    )
    parser.add_argument(
        "--serial",
        type=str,
        default=os.environ.get("ANDROID_SERIAL") or None,
        help="Optional adb device serial",
    )
    parser.add_argument(
        "--max-vpn-pss-mb",
        type=float,
        default=110.0,
        help="Maximum allowed Total PSS memory in MiB for the isolated :vpn process",
    )
    args = parser.parse_args()

    try:
        run_walkthrough(args.apk, args.out, args.serial, args.max_vpn_pss_mb)
    except WalkthroughFailure as err:
        print(f"\nWALKTHROUGH FAILED: {err}", file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
