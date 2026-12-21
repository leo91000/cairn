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


# The two pools of light sit behind the stones, leaving the artwork untouched.
GLOW = """<defs>
  <radialGradient id="blue" cx="48%" cy="56%" r="44%">
    <stop stop-color="#426CB3"/>
    <stop offset=".33" stop-color="#2D5288"/>
    <stop offset=".66" stop-color="#294D80" stop-opacity=".36"/>
    <stop offset="1" stop-color="#294D80" stop-opacity="0"/>
  </radialGradient>
  <radialGradient id="amber" cx="53%" cy="34%" r="26%">
    <stop stop-color="#FFBD60" stop-opacity=".27"/>
    <stop offset="1" stop-color="#FFBD60" stop-opacity="0"/>
  </radialGradient>
</defs>"""


def glow(radius):
    return (
        GLOW
        + f'<rect width="24" height="24" rx="{radius}" fill="url(#blue)"/>'
        + f'<rect width="24" height="24" rx="{radius}" fill="url(#amber)"/>'
    )


def wordmark(color, pixels):
    return f'{stone_image(pixels, 0, 24)}\n<path fill="{color}" d="{LETTERS}"/>'


def dark_tile(pixels, *, android=False):
    radius = 6 if android else 5.6
    size = 12 if android else 20
    content = f"""<defs>
  <linearGradient id="night" x1="20%" x2="80%" y1="0%" y2="100%">
    <stop stop-color="#172E4F"/>
    <stop offset=".85" stop-color="#0A162B"/>
  </linearGradient>
</defs>
<rect width="24" height="24" rx="{radius}" fill="url(#night)"/>
{glow(radius)}
<rect x=".3" y=".3" width="23.4" height="23.4" rx="{radius - 0.3:.1f}" fill="none" stroke="#2F4D70" stroke-width=".6"/>
{stone_image(pixels, (24 - size) / 2, size)}"""
    return svg("24 24", content)


def tile(pixels, *, outline=False, maskable=False):
    radius = 0 if maskable else 5.6
    frame = f'<rect width="24" height="24" rx="{radius}" fill="{PAPER}"/>'
    if outline:
        frame += '\n<rect x=".25" y=".25" width="23.5" height="23.5" rx="5.6" fill="none" stroke="#346AA3" stroke-width=".5"/>'
    size = 15 if maskable else 20
    return svg("24 24", frame + "\n" + stone_image(pixels, (24 - size) / 2, size))


for suffix, color in [("", "#16151D"), ("-dark", "#F3F2F7")]:
    halo = glow(12) if suffix else ""
    (BRAND / f"cairn-symbol{suffix}.svg").write_text(svg("24 24", halo + stone_image(96, 0, 24)))
    (BRAND / f"cairn-wordmark{suffix}.svg").write_text(svg("98 24", halo + wordmark(color, 128)))


(BRAND / "cairn-app.svg").write_text(tile(112, outline=True))
(BRAND / "cairn-app-dark.svg").write_text(dark_tile(112))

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

# The system picks the splash and launcher before the app preference is available.
night = RES / "drawable-night-xxxhdpi/ic_cairn.png"
night.parent.mkdir(exist_ok=True)
night_glow = f'<g transform="translate(21 21) scale(2.75)">{glow(12)}</g>'
png(svg("108 108", night_glow + stone_image(256, 27, 54)), night, 432)

# Compose can be light while the device is dark, or vice versa.
png(dark_tile(96, android=True), RES / "drawable-xxxhdpi/cairn_tile_dark.png", 160)
light_tile = (
    f'<rect x=".3" y=".3" width="23.4" height="23.4" rx="5.7" fill="{PAPER}" '
    'stroke="#346AA3" stroke-width=".6"/>'
    + stone_image(96, 6, 12)
)
png(svg("24 24", light_tile), RES / "drawable-xxxhdpi/cairn_tile_light.png", 160)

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
