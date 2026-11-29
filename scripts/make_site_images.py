#!/usr/bin/env python3
"""Turns the app's offscreen renders into the download page's images.

    cd tools/ui_snapshots
    cargo run -- /tmp/site_en site
    GVA_SNAPSHOT_LANG=pt cargo run -- /tmp/site_pt site
    cd ../.. && python3 scripts/make_site_images.py /tmp/site_en /tmp/site_pt

Writes site/assets/img/screens/<lang>/<shot>-<width>.webp (the 2x render and a
half-size copy, for srcset) and site/assets/img/og-image.png (the link preview).
Needs Pillow with WebP support.
"""

import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "site/assets/img"
FONT = ROOT / "site/assets/fonts/Ubuntu-Light.ttf"
SHOTS = ["pedals", "pedals_light", "tuner", "tuner_light", "tabs", "tabs_light", "presets", "presets_light", "phone", "phone_light"]
# frontend::style::Palette::dark
BACKGROUND = (22, 22, 25)
ACCENT = (255, 170, 60)
TEXT = (225, 225, 230)
TEXT_DIM = (150, 150, 160)


def screens(src: Path, lang: str):
    out = OUT / "screens" / lang
    out.mkdir(parents=True, exist_ok=True)
    for name in SHOTS:
        im = Image.open(src / f"{name}.png").convert("RGB")
        for scale in (1, 2):
            w = im.width * scale // 2
            copy = im if scale == 2 else im.resize((w, im.height // 2), Image.LANCZOS)
            path = out / f"{name}-{w}.webp"
            copy.save(path, "WEBP", quality=82, method=6)
        print(f"{lang}/{name}: {im.width // 2} and {im.width} px wide")


def og_image(src: Path):
    """1200 x 630: icon, name and tagline over the pedalboard."""
    W, H = 1200, 630
    card = Image.new("RGB", (W, H), BACKGROUND)
    shot = Image.open(src / "pedals.png").convert("RGB")
    shot = shot.resize((int(shot.width * 0.5), int(shot.height * 0.5)), Image.LANCZOS)
    card.paste(shot.crop((0, 0, W - 80, H - 230)), (80, 230))
    # Fade the screenshot into the background towards the top.
    fade = Image.new("L", (W, H), 0)
    draw = ImageDraw.Draw(fade)
    for y in range(230, 330):
        draw.line([(0, y), (W, y)], fill=int(255 * (1 - (y - 230) / 100)))
    draw.rectangle([0, 0, W, 230], fill=255)
    card = Image.composite(Image.new("RGB", (W, H), BACKGROUND), card, fade)
    icon = Image.open(OUT / "icon-512.png").convert("RGBA").resize((150, 150), Image.LANCZOS)
    card.paste(icon, (64, 48), icon)
    draw = ImageDraw.Draw(card)
    draw.text((232, 70), "Guitar Virtual Amp", font=ImageFont.truetype(str(FONT), 64), fill=TEXT)
    draw.text(
        (236, 150),
        "Free guitar effects, tabs and practice for desktop and Android",
        font=ImageFont.truetype(str(FONT), 28),
        fill=TEXT_DIM,
    )
    draw.rectangle([0, 0, W, 8], fill=ACCENT)
    card.save(OUT / "og-image.png", optimize=True)
    print("og-image.png")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    en, pt = Path(sys.argv[1]), Path(sys.argv[2])
    screens(en, "en")
    screens(pt, "pt")
    og_image(en)


if __name__ == "__main__":
    main()
