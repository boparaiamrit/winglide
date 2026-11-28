#!/usr/bin/env python3
"""Generate README screenshots and the 2000x1000 cover banner for WinGlide.

Safety rules (matching tez-desktop-app/SKILL.md):
  - Never injects mouse or keyboard input anywhere on the desktop.
  - Launches `winglide.exe --demo-state` (which skips global hooks and uses a temp demo file).
  - Navigates exclusively via WinGlide's local socket (`127.0.0.1:24849` `go <page>`).
  - Captures ONLY WinGlide's own HWND via `PrintWindow(PW_RENDERFULLCONTENT)`.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wt
import pathlib
import socket
import subprocess
import sys
import time

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOCS_IMG = ROOT / "docs" / "images"
ASSETS = ROOT / "assets"
EXE = ROOT / "target" / "release" / "winglide.exe"
INSTANCE_PORT = 24859

user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # PER_MONITOR_AWARE_V2
user32.GetDC.restype = wt.HDC
user32.GetDC.argtypes = [wt.HWND]
user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
user32.PrintWindow.argtypes = [wt.HWND, wt.HDC, wt.UINT]
user32.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
user32.IsIconic.argtypes = [wt.HWND]
user32.IsWindowVisible.argtypes = [wt.HWND]
user32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
user32.GetWindowTextW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
gdi32.CreateCompatibleDC.restype = wt.HDC
gdi32.CreateCompatibleDC.argtypes = [wt.HDC]
gdi32.CreateCompatibleBitmap.restype = wt.HBITMAP
gdi32.CreateCompatibleBitmap.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int]
gdi32.SelectObject.restype = wt.HGDIOBJ
gdi32.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]
gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
gdi32.DeleteDC.argtypes = [wt.HDC]
gdi32.GetDIBits.argtypes = [wt.HDC, wt.HBITMAP, wt.UINT, wt.UINT, ctypes.c_void_p, ctypes.c_void_p, wt.UINT]


class BIH(ctypes.Structure):
    _fields_ = [
        ("biSize", wt.DWORD),
        ("biWidth", wt.LONG),
        ("biHeight", wt.LONG),
        ("biPlanes", wt.WORD),
        ("biBitCount", wt.WORD),
        ("biCompression", wt.DWORD),
        ("biSizeImage", wt.DWORD),
        ("biXPelsPerMeter", wt.LONG),
        ("biYPelsPerMeter", wt.LONG),
        ("biClrUsed", wt.DWORD),
        ("biClrImportant", wt.DWORD),
    ]


def find_winglide_hwnd(target_pid: int) -> int | None:
    found: list[int] = []
    enum_proc = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

    def check(hwnd: int, _: int) -> bool:
        pid = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value == target_pid and user32.IsWindowVisible(hwnd) and not user32.IsIconic(hwnd):
            buf = ctypes.create_unicode_buffer(64)
            user32.GetWindowTextW(hwnd, buf, 64)
            if buf.value == "WinGlide":
                found.append(hwnd)
        return True

    user32.EnumWindows(enum_proc(check), 0)
    return found[0] if found else None


def snap_hwnd(hwnd: int) -> Image.Image:
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    w, h = r.right - r.left, r.bottom - r.top
    wdc = user32.GetDC(hwnd)
    mdc = gdi32.CreateCompatibleDC(wdc)
    bmp = gdi32.CreateCompatibleBitmap(wdc, w, h)
    gdi32.SelectObject(mdc, bmp)
    user32.PrintWindow(hwnd, mdc, 2)
    bih = BIH(ctypes.sizeof(BIH), w, -h, 1, 32, 0, 0, 0, 0, 0, 0)
    buf = ctypes.create_string_buffer(w * h * 4)
    gdi32.GetDIBits(mdc, bmp, 0, h, buf, ctypes.byref(bih), 0)
    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mdc)
    user32.ReleaseDC(hwnd, wdc)
    return Image.frombuffer("RGBA", (w, h), buf.raw, "raw", "BGRA", 0, 1).convert("RGBA")


def send_go(target: str) -> None:
    with socket.create_connection(("127.0.0.1", INSTANCE_PORT), timeout=1.5) as s:
        s.sendall(f"go {target}".encode("utf-8"))


def load_font(name: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(str(ASSETS / "fonts" / name), size)


def build_cover(overview_shot: Image.Image) -> Image.Image:
    W, H = 2000, 1000
    base = Image.new("RGBA", (W, H), (10, 12, 22, 255))

    # Ambient indigo + cyan radial glows matching tez & voicebar cover aesthetic
    glow_layer = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow_layer)
    gd.ellipse((-200, -140, 840, 760), fill=(36, 68, 168, 92))
    gd.ellipse((1040, 100, 2120, 1060), fill=(34, 156, 228, 48))
    glow_layer = glow_layer.filter(ImageFilter.GaussianBlur(135))
    base = Image.alpha_composite(base, glow_layer)

    draw = ImageDraw.Draw(base)
    for y in range(28, H, 36):
        for x in range(28, W, 36):
            draw.ellipse((x, y, x + 2, y + 2), fill=(148, 163, 184, 15))

    left_x = 92
    win_x, win_y = 1046, 138
    max_left_col_right = win_x - 68  # Strict 68px safety margin before window border!

    icon = Image.open(ASSETS / "winglide.png").convert("RGBA").resize((134, 134), Image.Resampling.LANCZOS)
    base.alpha_composite(icon, (left_x, 182))

    f_brand = load_font("Inter-700.ttf", 114)
    f_h1 = load_font("Inter-600.ttf", 38)
    f_sub = load_font("Inter-400.ttf", 23)
    f_pill = load_font("Inter-600.ttf", 20)

    headline = "Keyboard, mouse, mic & folders for 3 PCs"
    sub1 = "BLE + Wi-Fi Direct P2P + sub-ms UDP · Desktop-to-Desktop folder drop."
    sub2 = "Control Panel named shared mic · Multi-monitor DPI · 100% Rust + GPUI."

    draw.text((left_x + 156, 186), "winglide", font=f_brand, fill=(248, 250, 252, 255))
    draw.text((left_x + 2, 372), headline, font=f_h1, fill=(248, 250, 252, 255))
    draw.text((left_x + 2, 438), sub1, font=f_sub, fill=(158, 173, 196, 255))
    draw.text((left_x + 2, 476), sub2, font=f_sub, fill=(158, 173, 196, 255))

    # Hard check: verify zero text lines come anywhere near `win_x`
    for txt, fnt, ox in [
        ("winglide", f_brand, left_x + 156),
        (headline, f_h1, left_x + 2),
        (sub1, f_sub, left_x + 2),
        (sub2, f_sub, left_x + 2),
    ]:
        right_edge = ox + (draw.textbbox((0, 0), txt, font=fnt)[2])
        assert right_edge <= max_left_col_right, f"Text '{txt}' right={right_edge} > {max_left_col_right}"

    # Feature pills in 3 crisp rows (100% supported Inter glyphs — zero tofu boxes, subtle border like tez/voicebar)
    pill_rows = [
        ["BLE + Wi-Fi Direct P2P", "Sub-ms AC_VO UDP Fast-Lane"],
        ["Seamless Folder & Edge Drop", "Control Panel Named Shared Mic"],
        ["3-Laptop Mesh · Multi-Monitor", "High-DPI Mouse & Screen Sync"],
    ]
    py = 572
    for row in pill_rows:
        px = left_x + 2
        for label in row:
            bbox = draw.textbbox((0, 0), label, font=f_pill)
            tw = bbox[2] - bbox[0]
            pw, ph = tw + 42, 52
            assert px + pw <= max_left_col_right, f"Pill '{label}' right={px + pw} > {max_left_col_right}"
            draw.rounded_rectangle(
                (px, py, px + pw, py + ph),
                radius=26,
                fill=(18, 22, 34, 238),
                outline=(148, 163, 184, 48),
                width=1,
            )
            draw.text((px + 21, py + 13), label, font=f_pill, fill=(236, 242, 252, 255))
            px += pw + 16
        py += 68

    # Right column: Crisp framed live GPUI window screenshot bleeding cleanly off right edge like tez
    target_w = 1040
    ratio = target_w / overview_shot.width
    target_h = int(overview_shot.height * ratio)
    shot_resized = overview_shot.resize((target_w, target_h), Image.Resampling.LANCZOS)

    mask = Image.new("L", (target_w, target_h), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, target_w - 1, target_h - 1), radius=18, fill=255)

    shadow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        (win_x - 8, win_y + 16, win_x + target_w + 10, win_y + target_h + 24),
        radius=24,
        fill=(0, 0, 0, 185),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(30))
    base = Image.alpha_composite(base, shadow)

    framed = Image.new("RGBA", (target_w, target_h), (0, 0, 0, 0))
    framed.paste(shot_resized, (0, 0), mask)
    ImageDraw.Draw(framed).rounded_rectangle(
        (0, 0, target_w - 1, target_h - 1),
        radius=18,
        outline=(148, 163, 184, 62),
        width=2,
    )
    base.alpha_composite(framed, (win_x, win_y))
    return base.convert("RGB")


def main() -> None:
    DOCS_IMG.mkdir(parents=True, exist_ok=True)
    if "--cover-only" in sys.argv and (DOCS_IMG / "overview.png").exists():
        overview_img = Image.open(DOCS_IMG / "overview.png").convert("RGBA")
        cover = build_cover(overview_img)
        cover.save(DOCS_IMG / "cover.png", optimize=True)
        print(f"Rebuilt docs/images/cover.png ({cover.width}x{cover.height}) with verified non-overlapping bounds")
        return

    proc = subprocess.Popen([str(EXE), "--demo-state", f"--ipc-port={INSTANCE_PORT}"])
    try:
        hwnd = None
        for _ in range(50):
            hwnd = find_winglide_hwnd(proc.pid)
            if hwnd:
                break
            time.sleep(0.15)
        if not hwnd:
            raise RuntimeError("WinGlide demo window did not appear")

        time.sleep(0.55)
        send_go("theme:dark")
        time.sleep(0.35)

        shots: dict[str, Image.Image] = {}
        for page, fname in [
            ("overview", "overview.png"),
            ("pair", "pair.png"),
            ("crossing", "crossing.png"),
            ("system", "system.png"),
        ]:
            send_go(page)
            time.sleep(0.45)
            img = snap_hwnd(hwnd)
            img.convert("RGB").save(DOCS_IMG / fname, quality=95)
            shots[page] = img
            print(f"Saved docs/images/{fname} ({img.width}x{img.height})")

        cover = build_cover(shots["overview"])
        cover.save(DOCS_IMG / "cover.png", optimize=True)
        print(f"Saved docs/images/cover.png ({cover.width}x{cover.height})")

        try:
            send_go("quit")
        except OSError:
            pass
    finally:
        try:
            proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            proc.terminate()


if __name__ == "__main__":
    main()
