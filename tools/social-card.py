"""Builds the link-preview images from docs/screenshot.jpg.

    python tools/social-card.py

docs/social.png  1280x640  GitHub's repository social preview (uploaded by hand in the settings)
web/social.png   1200x630  og:image of the browser demo

Needs Pillow.
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
PAPER = "#f5f2eb"
ACCENT = "#b44f26"
INK = "#27231d"
EDGE = "#d9d3c4"

TITLE = "Calx"
LINE = "A spreadsheet written in Rust"

BOLD = ["C:/Windows/Fonts/segoeuib.ttf", "DejaVuSans-Bold.ttf"]
REGULAR = ["C:/Windows/Fonts/segoeui.ttf", "DejaVuSans.ttf"]


def font(candidates, size):
    for name in candidates:
        try:
            return ImageFont.truetype(name, size)
        except OSError:
            pass
    return ImageFont.load_default(size)


def card(width, height, out):
    margin = 34
    baseline = 98
    top = 136

    image = Image.new("RGB", (width, height), PAPER)
    draw = ImageDraw.Draw(image)

    title = font(BOLD, 76)
    draw.text((margin, baseline), TITLE, font=title, fill=ACCENT, anchor="ls")
    x = margin + draw.textlength(TITLE, font=title) + 28
    draw.text((x, baseline), LINE, font=font(REGULAR, 40), fill=INK, anchor="ls")

    # Full width of the screenshot, never enlarged; its lower rows run off the card.
    shot = Image.open(ROOT / "docs" / "screenshot.jpg").convert("RGB")
    shot_width = min(shot.width, width - 2 * margin)
    if shot_width != shot.width:
        shot_height = round(shot.height * shot_width / shot.width)
        shot = shot.resize((shot_width, shot_height), Image.Resampling.LANCZOS)
    left = (width - shot.width) // 2
    draw.rectangle((left - 1, top - 1, left + shot.width, height), fill=EDGE)
    image.paste(shot, (left, top))

    image.save(out, optimize=True)
    print(f"{out.relative_to(ROOT)}: {width}x{height}, {out.stat().st_size // 1024} KB")


card(1280, 640, ROOT / "docs" / "social.png")
card(1200, 630, ROOT / "web" / "social.png")
