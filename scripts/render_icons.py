#!/usr/bin/env python3
"""Draws the app icon and renders every size the packages and the website need.

The icon is a knob from the pedalboard (`frontend::ui::widgets::Knob`: 270° sweep,
amber value arc, light pointer) on a dark card with the amber family stripe and a lit
bypass LED, in the colors of `frontend::style::Palette::dark`.

Writes, from the repository root:
  packaging/icons/icon.svg                 the master drawing (rounded, transparent corners)
  packaging/icons/<n>x<n>.png              32 ... 1024, for the window, .deb, AppImage, .app
  packaging/icons/icon.ico                 Windows exe and installer
  packaging/icons/icon.icns                macOS app bundle
  packaging/android/res/mipmap-*/ic_launcher.png
  site/assets/img/icon.svg, favicon-32.png, apple-touch-icon.png, icon-512.png

Needs `resvg` (`cargo install resvg`) and Pillow. Run: python3 scripts/render_icons.py
"""

import math
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent

# frontend::style::Palette::dark
ACCENT = "#FFAA3C"
CARD = "#28282D"
PANEL = "#1E1E22"
CARD_STROKE = "#3C3C44"
CONTROL = "#3A3A40"
KNOB_BODY = "#1C1C1F"
POINTER = "#EBEBEB"
LED_ON = "#FF4632"

SWEEP_START = 135.0  # degrees, y down: 7:30 o'clock (egui's -225°)
SWEEP = 270.0
VALUE = 0.75  # where the knob points, 0..1 of the sweep


def polar(cx, cy, r, deg):
    a = math.radians(deg)
    return cx + r * math.cos(a), cy + r * math.sin(a)


def arc(cx, cy, r, a0, a1):
    x0, y0 = polar(cx, cy, r, a0)
    x1, y1 = polar(cx, cy, r, a1)
    large = 1 if (a1 - a0) % 360 > 180 else 0
    return f"M {x0:.2f} {y0:.2f} A {r} {r} 0 {large} 1 {x1:.2f} {y1:.2f}"


def svg(full_bleed=False):
    """The icon on a 1024 canvas. `full_bleed` fills the whole square (for
    platforms that cut their own shape: iOS home screen, Android adaptive)."""
    if full_bleed:
        x, size, radius = 0, 1024, 0
    else:
        # macOS-style grid: 824 px body, 100 px margin.
        x, size, radius = 100, 824, 185
    cx, cy = 512, 548
    r = 0.30 * 1024
    value_end = SWEEP_START + SWEEP * VALUE
    px0, py0 = polar(cx, cy, r * 0.18, value_end)
    px1, py1 = polar(cx, cy, r * 0.66, value_end)
    led_x, led_y = x + size - 0.16 * 824, x + 0.2 * 824
    stripe = 0.055 * 824
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
  <title>Guitar Virtual Amp</title>
  <defs>
    <linearGradient id="card" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="{CARD}"/>
      <stop offset="1" stop-color="{PANEL}"/>
    </linearGradient>
    <radialGradient id="glow">
      <stop offset="0" stop-color="{LED_ON}" stop-opacity="0.55"/>
      <stop offset="1" stop-color="{LED_ON}" stop-opacity="0"/>
    </radialGradient>
    <clipPath id="body"><rect x="{x}" y="{x}" width="{size}" height="{size}" rx="{radius}"/></clipPath>
  </defs>
  <g clip-path="url(#body)">
    <rect x="{x}" y="{x}" width="{size}" height="{size}" fill="url(#card)"/>
    <rect x="{x}" y="{x}" width="{size}" height="{stripe:.1f}" fill="{ACCENT}"/>
  </g>
  {"" if full_bleed else f'<rect x="{x + 4}" y="{x + 4}" width="{size - 8}" height="{size - 8}" rx="{radius - 4}" fill="none" stroke="{CARD_STROKE}" stroke-width="8"/>'}
  <circle cx="{led_x:.1f}" cy="{led_y:.1f}" r="70" fill="url(#glow)"/>
  <circle cx="{led_x:.1f}" cy="{led_y:.1f}" r="30" fill="{LED_ON}"/>
  <circle cx="{led_x - 9:.1f}" cy="{led_y - 9:.1f}" r="9" fill="#FFFFFF" fill-opacity="0.47"/>
  <path d="{arc(cx, cy, r, SWEEP_START, SWEEP_START + SWEEP)}" fill="none" stroke="{CONTROL}" stroke-width="46" stroke-linecap="round"/>
  <path d="{arc(cx, cy, r, SWEEP_START, value_end)}" fill="none" stroke="{ACCENT}" stroke-width="46" stroke-linecap="round"/>
  <circle cx="{cx}" cy="{cy}" r="{r * 0.74:.1f}" fill="{KNOB_BODY}" stroke="#5A5A5A" stroke-width="8"/>
  <line x1="{px0:.1f}" y1="{py0:.1f}" x2="{px1:.1f}" y2="{py1:.1f}" stroke="{POINTER}" stroke-width="34" stroke-linecap="round"/>
</svg>
"""


def render(svg_path, png_path, px):
    subprocess.run(["resvg", "-w", str(px), "-h", str(px), str(svg_path), str(png_path)], check=True)


def main():
    if shutil.which("resvg") is None:
        raise SystemExit("resvg not found: cargo install resvg")
    icons = ROOT / "packaging/icons"
    site = ROOT / "site/assets/img"
    icons.mkdir(parents=True, exist_ok=True)
    site.mkdir(parents=True, exist_ok=True)
    master = icons / "icon.svg"
    master.write_text(svg())
    shutil.copy(master, site / "icon.svg")
    with tempfile.TemporaryDirectory() as tmp:
        bleed = Path(tmp) / "bleed.svg"
        bleed.write_text(svg(full_bleed=True))
        for px in (32, 64, 128, 256, 512, 1024):
            render(master, icons / f"{px}x{px}.png", px)
        # Windows: one .ico with the usual sizes, drawn from the 256 px render.
        Image.open(icons / "256x256.png").save(
            icons / "icon.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
        )
        # macOS: a ready .icns, which cargo-packager uses as-is (its own
        # builder rejects sizes that have no 1x ICNS slot, like 64 and 1024).
        Image.open(icons / "1024x1024.png").save(icons / "icon.icns")
        # Android launcher icons (legacy, square with rounded corners).
        for density, px in (("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)):
            out = ROOT / f"packaging/android/res/mipmap-{density}"
            out.mkdir(parents=True, exist_ok=True)
            render(master, out / "ic_launcher.png", px)
        render(master, site / "favicon-32.png", 32)
        render(master, site / "icon-512.png", 512)
        # iOS draws its own rounded corners and fills transparency with black.
        render(bleed, site / "apple-touch-icon.png", 180)
    print("icons written to packaging/icons, packaging/android/res and site/assets/img")


if __name__ == "__main__":
    main()
