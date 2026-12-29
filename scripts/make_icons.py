"""Draws Opry's icons and README lockups in the colours of web/tokens.css. No libraries needed.

Usage: python scripts/make_icons.py
Writes web/icon.svg (simplified high-contrast favicon), web/icon-180.png, web/icon-192.png,
web/icon-512.png (full-detail record mark inside the 80% maskable safe zone), and
assets/logo-light.svg + assets/logo-dark.svg, and sets the two colours in
web/manifest.webmanifest. Run it again after changing the shapes here, or the brand or page
colours in web/tokens.css.
"""

import math
from pathlib import Path
import re
import struct
import zlib

ROOT = Path(__file__).resolve().parent.parent
WEB = ROOT / "web"
ASSETS = ROOT / "assets"

SAMPLES = 4  # per pixel, each way: smooth anti-aliased edges

# Full-detail record mark geometry in a 100x100 viewBox (tucked inside 80% maskable safe zone).
HERO_CX = 47.5
HERO_CY = 52.0
HERO_BARK_OUTER = (35.2, 1.45)
HERO_BARK_INNER = (30.8, 1.10)
HERO_BARK_LOBES = 14
HERO_BARK_PHASE = 0.3
HERO_RINGS = ((26.5, 1.025), (21.8, 0.925), (17.1, 0.925))
HERO_LABEL_R = 12.0
HERO_SPINDLE_R = 2.8

# Simplified favicon geometry in a 100x100 viewBox (no thin grooves, no tonearm: crisp at 16px).
FAV_CX = 50.0
FAV_CY = 50.0
FAV_BARK_OUTER = (41.5, 2.2)
FAV_BARK_INNER = (31.8, 1.55)
FAV_BARK_LOBES = 10
FAV_BARK_PHASE = 0.35
FAV_LABEL_R = 19.8
FAV_SPINDLE_R = 5.4

# Tonearm geometry (Hero mark).
ARM_P0 = (77.8, 25.5)
ARM_P1 = (71.5, 56.0)
ARM_P2 = (63.8, 64.0)
ARM_HALO_END = (63.2, 64.6)
CW_CENTER = (78.2, 22.0)
CW_ANGLE = math.radians(12.0)
CW_HALF = (2.9, 3.2)
CW_RADIUS = 1.5
PIVOT_CENTER = (76.5, 31.5)
HEAD_CENTER = (63.2, 64.6)
HEAD_ANGLE = math.radians(44.0)
HEAD_HALF = (4.6, 3.1)
HEAD_RADIUS = 1.5


def read_token_blocks():
    """Return (light_tokens, dark_tokens) mapping role name -> six-digit hex colour."""
    text = (WEB / "tokens.css").read_text(encoding="utf-8")
    light_raw, dark_raw = text.split(':root[data-theme="dark"]', 1)
    pattern = r"--([a-z-]+):\s*(#[0-9a-fA-F]{6})\s*;"
    return dict(re.findall(pattern, light_raw)), dict(re.findall(pattern, dark_raw))


def rgb(code):
    return tuple(int(code[i : i + 2], 16) for i in (1, 3, 5))


LIGHT_TOKENS, DARK_TOKENS = read_token_blocks()
GROUND = rgb(LIGHT_TOKENS["brand-ground"])
TRUNK = rgb(LIGHT_TOKENS["brand-trunk"])
LEAF = rgb(LIGHT_TOKENS["brand-leaf"])
BRASS = rgb(LIGHT_TOKENS["brand-brass"])

COS_CW, SIN_CW = math.cos(-CW_ANGLE), math.sin(-CW_ANGLE)
COS_HEAD, SIN_HEAD = math.cos(-HEAD_ANGLE), math.sin(-HEAD_ANGLE)


def bark_radius(angle, base_r, amp, lobes, phase):
    return base_r + amp * math.sin(lobes * angle + phase) + (amp * 0.25) * math.cos((lobes - 3) * angle + 0.7)


def dist_segment(px, py, ax, ay, bx, by):
    vx = bx - ax
    vy = by - ay
    wx = px - ax
    wy = py - ay
    denom = vx * vx + vy * vy
    t = max(0.0, min(1.0, (wx * vx + wy * vy) / denom))
    dx = px - (ax + t * vx)
    dy = py - (ay + t * vy)
    return math.hypot(dx, dy)


def in_rounded_box(px, py, cx, cy, cos_a, sin_a, hx, hy, r):
    dx = px - cx
    dy = py - cy
    lx = abs(dx * cos_a - dy * sin_a)
    ly = abs(dx * sin_a + dy * cos_a)
    qx = max(lx - (hx - r), 0.0)
    qy = max(ly - (hy - r), 0.0)
    return qx * qx + qy * qy <= r * r


def tonearm_colour(x, y):
    """Return the tonearm layer colour at (x, y), or None if outside the tonearm."""
    if x < 54.0 or x > 86.0 or y < 14.0 or y > 74.0:
        return None

    # Cartridge / headshell (top layer)
    if 54.0 <= x <= 72.0 and 56.0 <= y <= 74.0:
        dx = x - HEAD_CENTER[0]
        dy = y - HEAD_CENTER[1]
        lx = dx * COS_HEAD - dy * SIN_HEAD
        ly = dx * SIN_HEAD + dy * COS_HEAD
        # Stylus tip extending slightly from headshell
        if -7.2 <= lx <= -4.2 and abs(ly) <= 0.85:
            return BRASS
        ax = abs(lx)
        ay = abs(ly)
        qx = max(ax - (HEAD_HALF[0] - HEAD_RADIUS), 0.0)
        qy = max(ay - (HEAD_HALF[1] - HEAD_RADIUS), 0.0)
        d = math.hypot(qx, qy) - HEAD_RADIUS
        if d <= 0.0:
            return BRASS
        if d <= 1.3:
            return GROUND

    # Pivot ring
    dp = math.hypot(x - PIVOT_CENTER[0], y - PIVOT_CENTER[1])
    if dp <= 1.35:
        return GROUND
    if dp <= 4.1:
        return BRASS
    if dp <= 5.5:
        return GROUND

    # Counterweight block
    if 72.0 <= x <= 85.0 and 15.0 <= y <= 29.0:
        if in_rounded_box(x, y, CW_CENTER[0], CW_CENTER[1], COS_CW, SIN_CW, CW_HALF[0], CW_HALF[1], CW_RADIUS):
            return TRUNK

    # Arm shaft + dark separation halo
    d_arm = min(
        dist_segment(x, y, ARM_P0[0], ARM_P0[1], ARM_P1[0], ARM_P1[1]),
        dist_segment(x, y, ARM_P1[0], ARM_P1[1], ARM_P2[0], ARM_P2[1]),
    )
    if d_arm <= 1.55:
        return TRUNK
    d_halo = min(
        d_arm,
        dist_segment(x, y, ARM_P1[0], ARM_P1[1], ARM_HALO_END[0], ARM_HALO_END[1]),
    )
    if d_halo <= 3.3:
        return GROUND
    return None


def colour_at(x, y):
    """Colour at (x, y) in the 100x100 box for the full-detail record app icons."""
    arm = tonearm_colour(x, y)
    if arm is not None:
        return arm

    dx = x - HERO_CX
    dy = y - HERO_CY
    r = math.hypot(dx, dy)

    if r <= HERO_SPINDLE_R:
        return GROUND
    if r <= HERO_LABEL_R:
        return BRASS

    if 15.5 <= r <= 28.0:
        for ring_r, half_w in HERO_RINGS:
            if abs(r - ring_r) <= half_w:
                return TRUNK

    if 29.0 <= r <= 37.5:
        angle = math.atan2(dy, dx)
        r_out = bark_radius(angle, HERO_BARK_OUTER[0], HERO_BARK_OUTER[1], HERO_BARK_LOBES, HERO_BARK_PHASE)
        r_in = bark_radius(angle, HERO_BARK_INNER[0], HERO_BARK_INNER[1], HERO_BARK_LOBES, HERO_BARK_PHASE)
        if r_in <= r <= r_out:
            return LEAF

    return GROUND


def draw(size):
    rows = []
    step = 100.0 / (size * SAMPLES)
    inv_samples = 1.0 / (SAMPLES * SAMPLES)
    for py in range(size):
        row = bytearray([0])  # filter type: none
        base_y = py * SAMPLES
        for px in range(size):
            r_tot = g_tot = b_tot = 0
            base_x = px * SAMPLES
            for sy in range(SAMPLES):
                y = (base_y + sy + 0.5) * step
                for sx in range(SAMPLES):
                    cr, cg, cb = colour_at((base_x + sx + 0.5) * step, y)
                    r_tot += cr
                    g_tot += cg
                    b_tot += cb
            row.append(round(r_tot * inv_samples))
            row.append(round(g_tot * inv_samples))
            row.append(round(b_tot * inv_samples))
        rows.append(bytes(row))
    return b"".join(rows)


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)


def png(size):
    header = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)  # 8 bits, RGB, no alpha
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(draw(size), 9)) + chunk(b"IEND", b"")


def wavy_bark_path(cx, cy, base_r, amp, lobes, phase, steps=96):
    """Smooth closed Catmull-Rom cubic Bezier contour for the organic oak-bark rim."""
    pts = []
    for i in range(steps):
        a = (i / steps) * math.tau
        r = bark_radius(a, base_r, amp, lobes, phase)
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    parts = [f"M{pts[0][0]:.2f} {pts[0][1]:.2f}"]
    for i in range(steps):
        p0 = pts[(i - 1) % steps]
        p1 = pts[i]
        p2 = pts[(i + 1) % steps]
        p3 = pts[(i + 2) % steps]
        c1x = p1[0] + (p2[0] - p0[0]) / 6.0
        c1y = p1[1] + (p2[1] - p0[1]) / 6.0
        c2x = p2[0] - (p3[0] - p1[0]) / 6.0
        c2y = p2[1] - (p3[1] - p1[1]) / 6.0
        parts.append(f"C{c1x:.2f} {c1y:.2f} {c2x:.2f} {c2y:.2f} {p2[0]:.2f} {p2[1]:.2f}")
    return " ".join(parts) + "Z"


def favicon_svg():
    """Simplified high-contrast favicon: chunky oak-bark rim + warm brass record hub (no arm)."""
    outer = wavy_bark_path(FAV_CX, FAV_CY, FAV_BARK_OUTER[0], FAV_BARK_OUTER[1], FAV_BARK_LOBES, FAV_BARK_PHASE, steps=80)
    inner = wavy_bark_path(FAV_CX, FAV_CY, FAV_BARK_INNER[0], FAV_BARK_INNER[1], FAV_BARK_LOBES, FAV_BARK_PHASE, steps=80)
    ground = LIGHT_TOKENS["brand-ground"]
    leaf = LIGHT_TOKENS["brand-leaf"]
    brass = LIGHT_TOKENS["brand-brass"]
    return "\n".join([
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" role="img" aria-label="Opry">',
        f'  <rect width="100" height="100" rx="20" fill="{ground}"/>',
        f'  <path d="{outer} {inner}" fill="{leaf}" fill-rule="evenodd"/>',
        f'  <circle cx="{FAV_CX:g}" cy="{FAV_CY:g}" r="{FAV_LABEL_R:g}" fill="{brass}"/>',
        f'  <circle cx="{FAV_CX:g}" cy="{FAV_CY:g}" r="{FAV_SPINDLE_R:g}" fill="{ground}"/>',
        "</svg>",
        "",
    ])


def hero_mark_elements(indent="    ", border=None):
    """Reusable full-detail 100x100 record mark elements for README SVG lockups."""
    outer = wavy_bark_path(HERO_CX, HERO_CY, HERO_BARK_OUTER[0], HERO_BARK_OUTER[1], HERO_BARK_LOBES, HERO_BARK_PHASE)
    inner = wavy_bark_path(HERO_CX, HERO_CY, HERO_BARK_INNER[0], HERO_BARK_INNER[1], HERO_BARK_LOBES, HERO_BARK_PHASE)
    ground = LIGHT_TOKENS["brand-ground"]
    leaf = LIGHT_TOKENS["brand-leaf"]
    trunk = LIGHT_TOKENS["brand-trunk"]
    brass = LIGHT_TOKENS["brand-brass"]
    border_attr = f' stroke="{border}" stroke-width="1.5"' if border else ""
    lines = [
        f'<rect x="0.75" y="0.75" width="98.5" height="98.5" rx="22" fill="{ground}"{border_attr}/>',
        f'<path d="{outer} {inner}" fill="{leaf}" fill-rule="evenodd"/>',
        f'<circle cx="{HERO_CX:g}" cy="{HERO_CY:g}" r="26.5" fill="none" stroke="{trunk}" stroke-width="2.05" opacity="0.94"/>',
        f'<circle cx="{HERO_CX:g}" cy="{HERO_CY:g}" r="21.8" fill="none" stroke="{trunk}" stroke-width="1.85" opacity="0.88"/>',
        f'<circle cx="{HERO_CX:g}" cy="{HERO_CY:g}" r="17.1" fill="none" stroke="{trunk}" stroke-width="1.85" opacity="0.85"/>',
        f'<circle cx="{HERO_CX:g}" cy="{HERO_CY:g}" r="{HERO_LABEL_R:g}" fill="{brass}"/>',
        f'<circle cx="{HERO_CX:g}" cy="{HERO_CY:g}" r="{HERO_SPINDLE_R:g}" fill="{ground}"/>',
        f'<path d="M 77.8 25.5 L 71.5 56.0 L 63.2 64.6" fill="none" stroke="{ground}" stroke-width="6.6" stroke-linecap="round" stroke-linejoin="round"/>',
        f'<path d="M 77.8 25.5 L 71.5 56.0 L 63.8 64.0" fill="none" stroke="{trunk}" stroke-width="3.1" stroke-linecap="round" stroke-linejoin="round"/>',
        f'<rect x="75.3" y="18.8" width="5.8" height="6.4" rx="1.5" transform="rotate(12 78.2 22.0)" fill="{trunk}"/>',
        f'<circle cx="76.5" cy="31.5" r="4.1" fill="{brass}" stroke="{ground}" stroke-width="1.4"/>',
        f'<circle cx="76.5" cy="31.5" r="1.35" fill="{ground}"/>',
        '<g transform="translate(63.2 64.6) rotate(44)">',
        f'  <rect x="-4.6" y="-3.1" width="9.2" height="6.2" rx="1.5" fill="{brass}" stroke="{ground}" stroke-width="1.3"/>',
        f'  <line x1="-6.4" y1="0" x2="-4.4" y2="0" stroke="{brass}" stroke-width="1.7" stroke-linecap="round"/>',
        "</g>",
    ]
    return "\n".join(indent + line for line in lines)


def lockup_svg(dark):
    """Horizontal brand lockup (record mark + radio nameplate wordmark) for README and docs."""
    over_colour = DARK_TOKENS["warn"] if dark else LIGHT_TOKENS["warn"]
    main_colour = DARK_TOKENS["text"] if dark else LIGHT_TOKENS["brand-ground"]
    sub_colour = DARK_TOKENS["text-muted"] if dark else LIGHT_TOKENS["text-muted"]
    icon_border = DARK_TOKENS["border"] if dark else None
    font = '"Trebuchet MS", "Segoe UI", system-ui, -apple-system, sans-serif'
    return "\n".join([
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 430 116" width="430" height="116" role="img" aria-label="The Old Oak Opry">',
        '  <g transform="translate(8, 8)">',
        hero_mark_elements(indent="    ", border=icon_border),
        "  </g>",
        '  <g transform="translate(132, 0)">',
        f'    <line x1="2" y1="26" x2="22" y2="26" stroke="{over_colour}" stroke-width="1.6" stroke-linecap="round" opacity="0.8"/>',
        f'    <text x="98" y="30.5" text-anchor="middle" font-family=\'{font}\' font-size="12.5" font-weight="700" letter-spacing="3.2" fill="{over_colour}">THE OLD OAK</text>',
        f'    <line x1="174" y1="26" x2="194" y2="26" stroke="{over_colour}" stroke-width="1.6" stroke-linecap="round" opacity="0.8"/>',
        f'    <text x="0" y="84" font-family=\'{font}\' font-size="56" font-weight="800" letter-spacing="11" fill="{main_colour}">OPRY</text>',
        f'    <text x="2" y="104" font-family="system-ui, -apple-system, &quot;Segoe UI&quot;, sans-serif" font-size="13" font-weight="500" letter-spacing="0.4" fill="{sub_colour}">Private household audio bridge</text>',
        "  </g>",
        "</svg>",
        "",
    ])


def manifest(text):
    """Set the manifest's two colours: the page behind the launch, and the app's frame."""
    text = re.sub(r'("background_color": )"[^"]*"', lambda found: f'{found.group(1)}"{LIGHT_TOKENS["surface-page"]}"', text)
    return re.sub(r'("theme_color": )"[^"]*"', lambda found: f'{found.group(1)}"{LIGHT_TOKENS["brand-ground"]}"', text)


def main():
    (WEB / "icon.svg").write_text(favicon_svg(), encoding="utf-8", newline="\n")
    (ASSETS / "logo-light.svg").write_text(lockup_svg(dark=False), encoding="utf-8", newline="\n")
    (ASSETS / "logo-dark.svg").write_text(lockup_svg(dark=True), encoding="utf-8", newline="\n")
    listing = WEB / "manifest.webmanifest"
    listing.write_text(manifest(listing.read_text(encoding="utf-8")), encoding="utf-8", newline="\n")
    for size in (180, 192, 512):
        path = WEB / f"icon-{size}.png"
        path.write_bytes(png(size))
        print(path.name, path.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
