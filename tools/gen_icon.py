#!/usr/bin/env python3
"""Zero-dependency procedural icon generator for WinGlide.

Produces:
  - assets/winglide.svg  (master vector mark: 3 widescreen Windows laptops + cyan glide beam)
  - assets/winglide.png  (512x512 2x2-supersampled RGBA PNG)
  - assets/winglide.ico  (multi-size Windows ICO: 16, 24, 32, 48, 64, 128, 256 px PNG frames)
"""

from __future__ import annotations

import math
import pathlib
import struct
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


def sd_rounded_box(px: float, py: float, cx: float, cy: float, hw: float, hh: float, r: float) -> float:
    qx = abs(px - cx) - (hw - r)
    qy = abs(py - cy) - (hh - r)
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r


def sd_segment(px: float, py: float, ax: float, ay: float, bx: float, by: float) -> float:
    pax, pay = px - ax, py - ay
    bax, bay = bx - ax, by - ay
    denom = bax * bax + bay * bay
    h = clamp((pax * bax + pay * bay) / denom) if denom > 1e-9 else 0.0
    return math.hypot(pax - bax * h, pay - bay * h)


def mix(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def blend(dst: tuple[float, float, float, float], src_rgb: tuple[float, float, float], src_a: float) -> tuple[float, float, float, float]:
    if src_a <= 0.0:
        return dst
    dr, dg, db, da = dst
    sr, sg, sb = src_rgb
    out_a = src_a + da * (1.0 - src_a)
    if out_a <= 1e-6:
        return (0.0, 0.0, 0.0, 0.0)
    out_r = (sr * src_a + dr * da * (1.0 - src_a)) / out_a
    out_g = (sg * src_a + dg * da * (1.0 - src_a)) / out_a
    out_b = (sb * src_a + db * da * (1.0 - src_a)) / out_a
    return (out_r, out_g, out_b, out_a)


def sample_icon(u: float, v: float, aa: float) -> tuple[float, float, float, float]:
    d_tile = sd_rounded_box(u, v, 0.5, 0.5, 0.455, 0.455, 0.215)
    tile_a = 1.0 - smoothstep(-aa, aa, d_tile)
    if tile_a <= 0.0:
        return (0.0, 0.0, 0.0, 0.0)

    diag = clamp((u * 0.45 + v * 0.65))
    bg_r = mix(11.0, 16.0, diag)
    bg_g = mix(18.0, 29.0, diag)
    bg_b = mix(35.0, 58.0, diag)

    glow = math.exp(-(((u - 0.50) / 0.38) ** 2 + ((v - 0.47) / 0.30) ** 2))
    bg_r = mix(bg_r, 14.0, glow * 0.44)
    bg_g = mix(bg_g, 118.0, glow * 0.42)
    bg_b = mix(bg_b, 204.0, glow * 0.48)

    col: tuple[float, float, float, float] = (bg_r, bg_g, bg_b, tile_a)

    ring = 1.0 - smoothstep(0.0, aa * 1.8, abs(d_tile + 0.012) - 0.004)
    col = blend(col, (96.0, 185.0, 255.0), ring * 0.28 * tile_a)

    # Three widescreen laptop displays arranged side-by-side: Left, Center, Right
    screens = [
        (0.215, 0.515, 0.112, 0.082, 0.022, False),
        (0.500, 0.485, 0.136, 0.100, 0.026, True),
        (0.785, 0.515, 0.112, 0.082, 0.022, False),
    ]

    for cx, cy, hw, hh, rad, is_center in screens:
        d_scr = sd_rounded_box(u, v, cx, cy, hw, hh, rad)
        fill_a = 1.0 - smoothstep(-aa, aa, d_scr)
        if fill_a > 0.0:
            col = blend(col, (20.0, 58.0, 98.0) if is_center else (16.0, 36.0, 66.0), fill_a * 0.92 * tile_a)

        border_w = 0.011 if is_center else 0.009
        stroke_a = 1.0 - smoothstep(-aa, aa, abs(d_scr + border_w * 0.5) - border_w * 0.5)
        if stroke_a > 0.0:
            stroke_rgb = (56.0, 217.0, 255.0) if is_center else (110.0, 168.0, 235.0)
            col = blend(col, stroke_rgb, stroke_a * (0.96 if is_center else 0.74) * tile_a)

        # Widescreen laptop deck lip wider than the bezel
        d_base = sd_segment(u, v, cx - hw * 1.08, cy + hh + 0.026, cx + hw * 1.08, cy + hh + 0.026) - 0.0085
        base_a = 1.0 - smoothstep(-aa, aa, d_base)
        if base_a > 0.0:
            base_rgb = (94.0, 224.0, 255.0) if is_center else (105.0, 150.0, 205.0)
            col = blend(col, base_rgb, base_a * 0.82 * tile_a)

    # Edge portals between laptops
    for seam_x in (0.346, 0.654):
        d_portal = sd_segment(u, v, seam_x, 0.415, seam_x, 0.585) - 0.0065
        portal_glow = math.exp(-max(d_portal, 0.0) / 0.026)
        col = blend(col, (34.0, 211.0, 238.0), portal_glow * 0.42 * tile_a)
        portal_core = 1.0 - smoothstep(-aa, aa, d_portal)
        col = blend(col, (186.0, 246.0, 255.0), portal_core * 0.88 * tile_a)

    # Sweeping glide arc across all three laptops
    if 0.15 <= u <= 0.85:
        t_arc = clamp((u - 0.19) / 0.60)
        arc_y = 0.520 - 0.095 * math.sin(math.pi * t_arc)
        dist_arc = abs(v - arc_y)
        arc_glow = math.exp(-dist_arc / 0.026) * smoothstep(0.16, 0.21, u) * (1.0 - smoothstep(0.77, 0.83, u))
        col = blend(col, (56.0, 189.0, 248.0), arc_glow * 0.58 * tile_a)
        arc_core = (1.0 - smoothstep(0.0105, 0.0105 + aa * 1.4, dist_arc)) * smoothstep(0.18, 0.21, u) * (1.0 - smoothstep(0.77, 0.80, u))
        col = blend(col, (240.0, 252.0, 255.0), arc_core * 0.97 * tile_a)

    tip_x, tip_y = 0.822, 0.512
    d_head1 = sd_segment(u, v, 0.758, 0.468, tip_x, tip_y) - 0.012
    d_head2 = sd_segment(u, v, 0.758, 0.556, tip_x, tip_y) - 0.012
    head_a = 1.0 - smoothstep(-aa, aa, min(d_head1, d_head2))
    col = blend(col, (255.0, 255.0, 255.0), head_a * 0.98 * tile_a)

    d_dot = math.hypot(u - 0.205, v - 0.518) - 0.022
    dot_a = 1.0 - smoothstep(-aa, aa, d_dot)
    col = blend(col, (125.0, 243.0, 255.0), dot_a * 0.96 * tile_a)

    return col


def render_rgba(size: int) -> bytes:
    buf = bytearray(size * size * 4)
    aa = 0.85 / size
    offsets = (0.25, 0.75)
    idx = 0
    for y in range(size):
        for x in range(size):
            ar = ag = ab = aa_sum = 0.0
            for oy in offsets:
                v = (y + oy) / size
                for ox in offsets:
                    u = (x + ox) / size
                    r, g, b, a = sample_icon(u, v, aa)
                    ar += r * a
                    ag += g * a
                    ab += b * a
                    aa_sum += a
            a_avg = aa_sum * 0.25
            if a_avg > 1e-5:
                buf[idx] = int(clamp(ar / aa_sum, 0.0, 255.0) + 0.5)
                buf[idx + 1] = int(clamp(ag / aa_sum, 0.0, 255.0) + 0.5)
                buf[idx + 2] = int(clamp(ab / aa_sum, 0.0, 255.0) + 0.5)
                buf[idx + 3] = int(clamp(a_avg * 255.0, 0.0, 255.0) + 0.5)
            idx += 4
    return bytes(buf)


def encode_png(width: int, height: int, rgba: bytes) -> bytes:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    stride = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def encode_ico(sizes: list[int]) -> bytes:
    pngs = [(s, encode_png(s, s, render_rgba(s))) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    entries = bytearray()
    payload = bytearray()
    for s, data in pngs:
        dim = 0 if s >= 256 else s
        entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset))
        payload.extend(data)
        offset += len(data)
    return header + bytes(entries) + bytes(payload)


SVG_SOURCE = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#0b1223"/>
      <stop offset="55%" stop-color="#102242"/>
      <stop offset="100%" stop-color="#0e4a7b"/>
    </linearGradient>
    <linearGradient id="beam" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="#67e8f9"/>
      <stop offset="50%" stop-color="#f0fcff"/>
      <stop offset="100%" stop-color="#38bdf8"/>
    </linearGradient>
  </defs>
  <rect x="24" y="24" width="464" height="464" rx="110" fill="url(#bg)" stroke="#38bdf8" stroke-opacity="0.28" stroke-width="4"/>
  <rect x="53" y="222" width="115" height="84" rx="11" fill="#102442" stroke="#6ea8eb" stroke-opacity="0.76" stroke-width="5"/>
  <line x1="48" y1="319" x2="173" y2="319" stroke="#6996cd" stroke-width="8" stroke-linecap="round"/>
  <rect x="186" y="197" width="140" height="102" rx="13" fill="#143a62" stroke="#38d9ff" stroke-width="6"/>
  <line x1="180" y1="313" x2="332" y2="313" stroke="#5ee0ff" stroke-width="9" stroke-linecap="round"/>
  <rect x="344" y="222" width="115" height="84" rx="11" fill="#102442" stroke="#6ea8eb" stroke-opacity="0.76" stroke-width="5"/>
  <line x1="339" y1="319" x2="464" y2="319" stroke="#6996cd" stroke-width="8" stroke-linecap="round"/>
  <line x1="177" y1="212" x2="177" y2="299" stroke="#baf6ff" stroke-width="5" stroke-linecap="round"/>
  <line x1="335" y1="212" x2="335" y2="299" stroke="#baf6ff" stroke-width="5" stroke-linecap="round"/>
  <path d="M 105 266 Q 256 184 414 262" fill="none" stroke="url(#beam)" stroke-width="11" stroke-linecap="round"/>
  <path d="M 388 239 L 421 262 L 388 285" fill="none" stroke="#ffffff" stroke-width="12" stroke-linecap="round" stroke-linejoin="round"/>
  <circle cx="105" cy="266" r="11" fill="#7df3ff"/>
</svg>
"""


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    (ASSETS / "winglide.svg").write_text(SVG_SOURCE, encoding="utf-8")
    png512 = encode_png(512, 512, render_rgba(512))
    (ASSETS / "winglide.png").write_bytes(png512)
    ico = encode_ico([16, 24, 32, 48, 64, 128, 256])
    (ASSETS / "winglide.ico").write_bytes(ico)
    print(f"Generated winglide.svg, winglide.png ({len(png512)} B), winglide.ico ({len(ico)} B)")


if __name__ == "__main__":
    main()
