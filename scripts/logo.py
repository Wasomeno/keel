#!/usr/bin/env python3
"""Export Keel's Slipstream assets for the desktop app, README and website."""

import argparse
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
BRAND = ASSETS / "brand"
WEB = ROOT / "website" / "assets"
UI = ROOT / "crates" / "ui" / "assets" / "icons"

SIZES = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
]


def make_icns(png_path: Path, icns_path: Path) -> None:
    """Generate a multi-resolution macOS .icns file from a master 1024x1024 PNG."""
    if shutil.which("iconutil") is None:
        print("iconutil not found; skipping .icns generation", file=sys.stderr)
        return

    iconset = icns_path.with_suffix(".iconset")
    iconset.mkdir(parents=True, exist_ok=True)
    try:
        base = Image.open(png_path)
        for fname, sz in SIZES:
            resized = base.resize((sz, sz), Image.LANCZOS)
            resized.save(iconset / fname)

        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(icns_path)], check=True)
    finally:
        shutil.rmtree(iconset, ignore_errors=True)


def export_ui_mark(source: Path) -> None:
    """Keep the bird and wing opening tintable at small UI sizes."""
    svg = ET.parse(source)
    ns = {"s": "http://www.w3.org/2000/svg"}

    def path_data(selector: str) -> str:
        path = svg.find(selector, ns)
        if path is None:
            raise ValueError(f"Missing Slipstream geometry: {selector}")
        return path.attrib["d"]

    wing = path_data("./s:g/s:path[@fill='url(#dark-steel)']")
    body = path_data("./s:g/s:path[@fill='url(#steel)']")
    opening = path_data(".//s:mask[@id='aperture']/s:path[@fill='#000000']")
    (UI / "logo-keel.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" '
        'viewBox="96 55 824 824" fill="currentColor">\n'
        f'  <path d="{wing}"/>\n'
        f'  <path fill-rule="evenodd" d="{body}{opening}"/>\n'
        '</svg>\n'
    )


def export_web_icons(source: Path, master: Image.Image) -> None:
    shutil.copyfile(source, WEB / source.name)
    master.resize((180, 180), Image.Resampling.LANCZOS).save(WEB / "apple-touch-icon.png")
    master.save(WEB / "favicon.ico", sizes=[(16, 16), (32, 32), (48, 48)])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--all", action="store_true", help="Also export UI and website icons")
    args = parser.parse_args()
    master = BRAND / "png" / "keel-slipstream-1024.png"
    with Image.open(master) as image:
        if image.size != (1024, 1024) or image.mode != "RGBA":
            raise ValueError("Prepared app icon must be a 1024×1024 RGBA PNG")
        if args.all:
            source = BRAND / "keel-slipstream.svg"
            export_ui_mark(source)
            export_web_icons(source, image)
    shutil.copyfile(master, ASSETS / "Keel.png")
    make_icns(ASSETS / "Keel.png", ASSETS / "Keel.icns")


if __name__ == "__main__":
    main()
