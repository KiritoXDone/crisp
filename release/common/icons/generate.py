#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["pillow==13.0.0", "resvg-py==0.6.0"]
# ///
"""Regenerate Interlock Crop on macOS with uv run release/common/icons/generate.py [--accent emerald]."""

import argparse
import subprocess
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory

from PIL import Image
from resvg_py import svg_to_bytes

PACKAGING = Path(__file__).resolve().parents[2]
ACCENTS = {
    "cobalt": ("crisp-b-blue", "#3BA6FF", "#2072FA", "#2597FB"),
    "emerald": ("crisp-b-emerald", "#00F2B4", "#00CC8E", "#00ECAA"),
}
SQUIRCLE = (
    "M 164 8 L 348 8 C 460 8 504 52 504 164 L 504 348 C 504 460 460 504 348 504 "
    "L 164 504 C 52 504 8 460 8 348 L 8 164 C 8 52 52 8 164 8 Z"
)
TUBE = (
    "M 121 379 L 121 195 A 74 74 0 0 1 195 121 L 379 121 A 27 27 0 0 1 379 175 "
    "L 195 175 A 20 20 0 0 0 175 195 L 175 379 A 27 27 0 0 1 121 379 Z"
)


def artwork(accent: str) -> str:
    uid, top, bottom, glow = ACCENTS[accent]
    return f"""  <defs>
    <clipPath id="{uid}-clip">
      <path d="{SQUIRCLE}"/>
    </clipPath>
    <linearGradient id="{uid}-bg" x1="256" y1="8" x2="256" y2="504" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#45454B"/>
      <stop offset="34%" stop-color="#323238"/>
      <stop offset="72%" stop-color="#1B1B1F"/>
      <stop offset="100%" stop-color="#121215"/>
    </linearGradient>
    <radialGradient id="{uid}-sheen" cx="256" cy="84" r="320" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.075"/>
      <stop offset="65%" stop-color="#FFFFFF" stop-opacity="0.015"/>
      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="{uid}-rim" x1="256" y1="8" x2="256" y2="504" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.22"/>
      <stop offset="35%" stop-color="#FFFFFF" stop-opacity="0.07"/>
      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.03"/>
    </linearGradient>
    <linearGradient id="{uid}-white" x1="256" y1="110" x2="256" y2="402" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FFFFFF"/>
      <stop offset="100%" stop-color="#E7EBF2"/>
    </linearGradient>
    <linearGradient id="{uid}-accent" x1="256" y1="110" x2="256" y2="402" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="{top}"/>
      <stop offset="100%" stop-color="{bottom}"/>
    </linearGradient>
    <filter id="{uid}-shadow" x="-20%" y="-20%" width="140%" height="140%">
      <feDropShadow dx="0" dy="6" stdDeviation="8" flood-color="#000000" flood-opacity="0.42"/>
    </filter>
    <filter id="{uid}-glow" x="-30%" y="-30%" width="160%" height="160%">
      <feDropShadow dx="0" dy="4" stdDeviation="10" flood-color="{glow}" flood-opacity="0.24"/>
    </filter>
  </defs>

  <!-- Dark obsidian continuous squircle -->
  <path d="{SQUIRCLE}" fill="url(#{uid}-bg)"/>
  <path d="{SQUIRCLE}" fill="url(#{uid}-sheen)"/>

  <!-- Blueprint precision icon grid (reference aesthetic) -->
  <g clip-path="url(#{uid}-clip)" fill="none" stroke="#FFFFFF" stroke-opacity="0.115" stroke-width="2">
    <line x1="8" y1="8" x2="504" y2="504"/>
    <line x1="504" y1="8" x2="8" y2="504"/>
    <circle cx="256" cy="256" r="204"/>
    <circle cx="256" cy="256" r="134"/>
  </g>

  <!-- Foreground architectural mark -->
  <g filter="url(#{uid}-shadow)">
    <path d="{TUBE}"
          fill="none" stroke="url(#{uid}-white)" stroke-width="14.5"
          stroke-linecap="round" stroke-linejoin="round"/>
  </g>
  <g filter="url(#{uid}-glow)" transform="rotate(180 256 256)">
    <path d="{TUBE}"
          fill="none" stroke="url(#{uid}-accent)" stroke-width="14.5"
          stroke-linecap="round" stroke-linejoin="round"/>
  </g>

  <!-- Subtle machined specular edge -->
  <path d="{SQUIRCLE}" fill="none" stroke="url(#{uid}-rim)" stroke-width="2.5"/>"""


def render(svg: str) -> Image.Image:
    # Supersample the wireframe once, then filter each size directly from this master.
    png = svg_to_bytes(svg_string=svg, width=2048, skip_system_fonts=True)
    return Image.open(BytesIO(png))


def mac_icon(art: str, work: Path) -> Path:
    # Map the path bounds (8..504) to 100..924. Apply the shadow in canvas units.
    image = render(f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
  <defs>
    <filter id="base-shadow" x="-15%" y="-15%" width="130%" height="130%">
      <feDropShadow dx="0" dy="12" stdDeviation="14" flood-color="#000000" flood-opacity="0.28"/>
    </filter>
  </defs>
  <g filter="url(#base-shadow)">
    <svg x="100" y="100" width="824" height="824" viewBox="8 8 496 496">
{art}
    </svg>
  </g>
</svg>""")
    iconset = work / "AppIcon.iconset"
    iconset.mkdir()
    for points in (16, 32, 128, 256, 512):
        for scale, suffix in ((1, ""), (2, "@2x")):
            size = points * scale
            png = iconset / f"icon_{points}x{points}{suffix}.png"
            image.resize((size, size), Image.Resampling.LANCZOS).save(png)
    icns = work / "AppIcon.icns"
    subprocess.run(["/usr/bin/iconutil", "-c", "icns", iconset, "-o", icns], check=True)
    return icns


def desktop_icons(svg: str, ico: Path, png: Path) -> None:
    image = render(svg)
    sizes = [(n, n) for n in (16, 24, 32, 48, 64, 128, 256)]
    # Bicubic avoids a bright halo around the full-bleed rim at small sizes.
    frames = [image.resize(size, Image.Resampling.BICUBIC) for size in sizes]
    image.save(ico, sizes=sizes, append_images=frames)
    frames[-1].save(png)  # Use the ICO's 256×256 frame for Linux thumbnails.
    # Use the same full-bleed artwork for the native About pane on every OS.
    frames[sizes.index((128, 128))].save(PACKAGING / "common/icons/crisp-128.png")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--accent", choices=ACCENTS, default="cobalt")
    accent = parser.parse_args().accent
    art = artwork(accent)
    uid = ACCENTS[accent][0]
    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" role="img" aria-label="Crisp Icon {uid}">
{art}
</svg>"""
    with TemporaryDirectory() as tmp:
        work = Path(tmp)
        icns = mac_icon(art, work)
        ico = work / "crisp.ico"
        png = work / "crisp.png"
        desktop_icons(svg, ico, png)
        (PACKAGING / "linux/crisp.svg").write_text(svg, encoding="utf-8")
        (PACKAGING / "linux/crisp.png").write_bytes(png.read_bytes())
        (PACKAGING / "macos/AppIcon.icns").write_bytes(icns.read_bytes())
        (PACKAGING / "windows/crisp.ico").write_bytes(ico.read_bytes())


if __name__ == "__main__":
    main()
