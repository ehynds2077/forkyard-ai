#!/usr/bin/env python3
"""Render the Forkyard icons from the artwork exported from the design file.

`assets/icon/tile.svg` is the source: a forklift carrying a crate on a graphite
tile that fills its 1024px box. To change the icon, export the tile again over
that file, then run `python3 scripts/render-icons.py` from the repository root.
It needs `rsvg-convert` (`brew install librsvg`) and writes:

  assets/forkyard-icon.svg      vector master of the macOS icon
  assets/forkyard-icon.png      macOS app and Dock icon, 1024px with transparent margins
  assets/forkyard-icon-ios.png  opaque, full-bleed iOS companion icon, also copied
                                into the companion's asset catalog
"""
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
TILE = ASSETS / "icon/tile.svg"
IOS_APP_ICON = ROOT / "ios/ForkyardCompanion/Sources/Assets.xcassets/AppIcon.appiconset/AppIcon.png"

# macOS draws an app's tile 824px wide in a 1024px canvas, over a soft shadow.
MARGIN = 100
SIDE = 1024 - 2 * MARGIN


def parts(tile):
    """The opening tag's attributes and the body of the exported SVG."""
    found = re.fullmatch(r"\s*<svg\b([^>]*)>(.*)</svg>\s*", tile, re.S)
    if not found:
        sys.exit(f"{TILE}: expected one <svg> element")
    return found.group(1), found.group(2)


def macos(tile):
    attributes, body = parts(tile)
    # The export names its XLink namespace, and the body's references need it.
    namespaces = " ".join(re.findall(r'xmlns(?::\w+)?="[^"]*"', attributes))
    # sRGB filtering avoids banding in the dark gradient.
    return f"""<svg {namespaces} viewBox="0 0 1024 1024" width="1024" height="1024">
<defs>
  <filter id="shadow" color-interpolation-filters="sRGB" x="-20%" y="-20%" width="140%" height="140%">
    <feGaussianBlur in="SourceAlpha" stdDeviation="14"/>
    <feOffset dy="12"/>
    <feComponentTransfer><feFuncA type="linear" slope="0.4"/></feComponentTransfer>
    <feMerge><feMergeNode/><feMergeNode in="SourceGraphic"/></feMerge>
  </filter>
</defs>
<g filter="url(#shadow)">
<svg x="{MARGIN}" y="{MARGIN}" width="{SIDE}" height="{SIDE}" viewBox="0 0 1024 1024" fill="none">{body}</svg>
</g>
</svg>
"""


def ios(tile):
    """iOS applies its own corner mask, so the tile's face runs to every edge
    and its rounded rim is left out."""
    face = re.search(r'<use [^>]*fill="(url\(#[^"]+\))"', tile)
    rim = re.compile(r'<path id="Edge"[^>]*/>\s*<g id="Graphite">.*?</g>', re.S)
    if not face or not rim.search(tile):
        sys.exit(f"{TILE}: expected the Edge path and the Graphite group of the tile")
    return rim.sub(f'<rect width="1024" height="1024" fill="{face.group(1)}"/>', tile, count=1)


def render(source, target):
    subprocess.run(["rsvg-convert", "-w", "1024", "-h", "1024", "-o", str(target), str(source)], check=True)


def require_opaque(path):
    """App Store icons must not have an alpha channel. rsvg-convert omits it for opaque art."""
    if path.read_bytes()[25] != 2:  # IHDR colour type: 2 is RGB, 6 is RGBA
        sys.exit(f"{path}: the iOS icon must be opaque RGB")


def main():
    if shutil.which("rsvg-convert") is None:
        sys.exit("rsvg-convert not found: brew install librsvg")
    tile = TILE.read_text()
    master = ASSETS / "forkyard-icon.svg"
    master.write_text(macos(tile))
    render(master, ASSETS / "forkyard-icon.png")
    with tempfile.TemporaryDirectory() as scratch:
        source = pathlib.Path(scratch) / "ios.svg"
        source.write_text(ios(tile))
        render(source, ASSETS / "forkyard-icon-ios.png")
    require_opaque(ASSETS / "forkyard-icon-ios.png")
    shutil.copyfile(ASSETS / "forkyard-icon-ios.png", IOS_APP_ICON)
    print("Rendered the Forkyard icons into assets/")


if __name__ == "__main__":
    main()
