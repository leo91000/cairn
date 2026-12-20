# /// script
# requires-python = ">=3.11"
# dependencies = ["cairosvg==2.8.2", "pillow==12.2.0"]
# ///
"""Regenerate Ember brand assets with uv run scripts/dev/generate-brand-icons.py."""

import base64
from io import BytesIO
from pathlib import Path
from xml.etree import ElementTree

import cairosvg
from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
SOURCES = Path(__file__).parent / "brand"
PUBLIC = ROOT / "apps/web/public"
BRAND = PUBLIC / "brand"
ICONS = PUBLIC / "icons"
RES = ROOT / "apps/android/app/src/main/res"
EMBER = Image.open(SOURCES / "ember.png")
LETTERS = ElementTree.parse(SOURCES / "lettering.svg").getroot()[0].attrib["d"]
PAPER = "#F4F2EC"


def svg(viewbox, content):
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
        f'viewBox="0 0 {viewbox}">\n{content}\n</svg>\n'
    )


def stone_image(pixels, offset, size):
    # External image references don't load when the SVG itself is an <img>.
    data = BytesIO()
    EMBER.resize((pixels, pixels), Image.Resampling.LANCZOS).save(data, format="PNG")
    encoded = base64.b64encode(data.getvalue()).decode()
    return (
        f'<image x="{offset}" y="{offset}" width="{size}" height="{size}" '
        f'xlink:href="data:image/png;base64,{encoded}"/>'
    )


def png(source, path, width):
    cairosvg.svg2png(bytestring=source.encode(), write_to=str(path), output_width=width)


def wordmark(color, pixels):
    return f'{stone_image(pixels, 0, 24)}\n<path fill="{color}" d="{LETTERS}"/>'


def tile(pixels, *, outline=False, maskable=False):
    radius = 0 if maskable else 5.6
    frame = f'<rect width="24" height="24" rx="{radius}" fill="{PAPER}"/>'
    if outline:
        frame += '\n<rect x=".25" y=".25" width="23.5" height="23.5" rx="5.6" fill="none" stroke="#346AA3" stroke-width=".5"/>'
    size = 15 if maskable else 20
    return svg("24 24", frame + "\n" + stone_image(pixels, (24 - size) / 2, size))


for suffix, color in [("", "#16151D"), ("-dark", "#F3F2F7")]:
    (BRAND / f"cairn-symbol{suffix}.svg").write_text(svg("24 24", stone_image(96, 0, 24)))
    (BRAND / f"cairn-app{suffix}.svg").write_text(tile(112, outline=bool(suffix)))
    (BRAND / f"cairn-wordmark{suffix}.svg").write_text(svg("98 24", wordmark(color, 128)))

(BRAND / "cairn-symbol-small.svg").write_text(svg("24 24", stone_image(48, 0, 24)))
(BRAND / "cairn-app-small.svg").write_text(tile(48))
(PUBLIC / "favicon.svg").write_text(tile(48, outline=True))

for name, size in [("icon-192", 192), ("icon-512", 512), ("apple-touch-icon", 180)]:
    png(tile(512), ICONS / f"{name}.png", size)
png(tile(512, maskable=True), ICONS / "icon-maskable-512.png", 512)

social = svg(
    "1200 630",
    '<rect width="1200" height="630" fill="#14365A"/>\n'
    f'<g transform="translate(257 231) scale(7)">{wordmark("#F3F2F7", 192)}</g>',
)
(BRAND / "cairn-social.svg").write_text(social)
png(social, BRAND / "cairn-social.png", 1200)
png(svg("98 24", wordmark("#16151D", 128)), BRAND / "cairn-wordmark.png", 312)

# The 108 dp adaptive foreground keeps the stones within the central 66 dp circle.
foreground = RES / "drawable-xxxhdpi/ic_cairn.png"
foreground.parent.mkdir(exist_ok=True)
png(svg("108 108", stone_image(256, 27, 54)), foreground, 432)

# Tinted launchers and notification badges need gaps between the stones.
paths = ElementTree.parse(ROOT / "crates/beacon/src/ember.svg").findall("{*}path")
silhouette = "\n".join(f'<path fill="white" d="{p.attrib["d"]}"/>' for p in paths)
png(svg("108 108", silhouette), ICONS / "badge.png", 96)

android_paths = "\n".join(
    f'        <path android:fillColor="#FFFFFF" android:pathData="{p.attrib["d"]}" />'
    for p in paths
)
(RES / "drawable/ic_cairn_monochrome.xml").write_text(
    '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
    '    android:width="108dp" android:height="108dp"\n'
    '    android:viewportWidth="108" android:viewportHeight="108">\n'
    '    <group android:scaleX="0.51" android:scaleY="0.51" android:pivotX="54" android:pivotY="54">\n'
    f'{android_paths}\n    </group>\n</vector>\n'
)
