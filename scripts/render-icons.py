#!/usr/bin/env python3
"""Draw the Agency icon: three pixel critters on a navy tile.

The sprites and palette below are the source of truth. Edit them, then run
`python3 scripts/render-icons.py` from the repository root. It needs
`rsvg-convert` (`brew install librsvg`) and writes:

  assets/agency-icon.svg      vector master of the macOS icon
  assets/agency-icon.png      macOS app and Dock icon, 1024px with transparent margins
  assets/agency-mark.png      the tile alone, for the brand mark inside the app
  assets/agency-icon-ios.png  opaque, full-bleed iOS companion icon, also copied
                              into the companion's asset catalog
"""
import math
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
IOS_APP_ICON = ROOT / "ios/AgencyCompanion/Sources/Assets.xcassets/AppIcon.appiconset/AppIcon.png"

# One character per pixel; "." is empty and "X" takes the critter's body colour.
SHADES = [
    "..XXXXXX..",
    ".XXXXXXXX.",
    ".XXXXXXXX.",
    "SSSSSSSSSS",
    ".SwSXXSwS.",
    ".XSSXXSSX.",
    ".XXXXXXXX.",
    ".XXXXXXXX.",
    ".XXXXXXXX.",
    ".XXXXXXXX.",
    "..X....X..",
    "..X....X..",
]
PROPELLER = [
    ".RRRkkBBB.",
    "....kk....",
    "...RRBB...",
    "..YYYYYY..",
    ".XXXXXXXX.",
    ".XeXXeXXX.",
    ".XeXXeXXX.",
    ".XXXXXXXX.",
    "..XXXXXX..",
    "...XXXX...",
    "..XX..XX..",
]
HEADPHONES = [
    ".....hhhhhh.....",
    "....h......h....",
    "...h..XXXX..h...",
    "..h.XXXXXXXX.h..",
    ".hhXXXXXXXXXXhh.",
    ".hgXXXXXXXXXXgh.",
    ".hhXXXeXXXXeXhh.",
    ".hhXXXeXXXXeXhh.",
    "..XXXXXXXXXXXX..",
    "..XXXXXXXXXXXX..",
    "...XX......XX...",
]
PALETTE = {
    "e": "#0b1536",  # eyes
    "S": "#0b1022",  # sunglasses
    "w": "#ffffff",  # lens glint
    "R": "#ff6b6b",  # beanie: red and blue propeller, yellow band, hub
    "B": "#3f7bff",
    "Y": "#ffd23d",
    "k": "#2a3354",
    "h": "#ff7eb0",  # headphones
    "g": "#ffd0e3",  # ear cup shine
}

# macOS icon grid: a 1024 canvas with an 824 tile at (100, 100).
CELL = 22  # one sprite pixel
GANG = [  # sprite, body colour, centre x, feet y
    (SHADES, "#a9c7ff", 316, 584),
    (HEADPHONES, "#5a8cff", 700, 584),
    (PROPELLER, "#eef3ff", 512, 800),
]
TILE_TOP, TILE_BOTTOM = "#1b2c66", "#0b1536"


def squircle(cx=512, cy=512, half=412, n=5.0, steps=720):
    points = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        c, s = math.cos(t), math.sin(t)
        x = cx + half * math.copysign(abs(c) ** (2 / n), c)
        y = cy + half * math.copysign(abs(s) ** (2 / n), s)
        points.append(f"{x:.1f},{y:.1f}")
    return "M" + " L".join(points) + " Z"


def runs(row):
    c = 0
    while c < len(row):
        start, ch = c, row[c]
        while c < len(row) and row[c] == ch:
            c += 1
        if ch != ".":
            yield start, c - start, ch


def critter(rows, body, cx, feet):
    colours = {**PALETTE, "X": body}
    x0 = cx - max(map(len, rows)) * CELL / 2
    y0 = feet - len(rows) * CELL
    out = [
        f'<rect x="{cx - 4 * CELL:.1f}" y="{feet + CELL * 0.25:.1f}" width="{8 * CELL:.1f}" '
        f'height="{CELL * 0.45:.1f}" fill="#030817" opacity="0.55"/>'
    ]
    for r, row in enumerate(rows):
        for c, n, ch in runs(row):
            # The half-unit overlap hides hairline seams between runs.
            out.append(
                f'<rect x="{x0 + c * CELL:.1f}" y="{y0 + r * CELL:.1f}" width="{n * CELL + 0.5:.1f}" '
                f'height="{CELL + 0.5:.1f}" fill="{colours[ch]}"/>'
            )
    return "".join(out)


def svg(kind):
    """kind is "macos" (full canvas), "mark" (tile only) or "ios" (square, full-bleed)."""
    gang = "".join(critter(*member) for member in GANG)
    view = "0 0 1024 1024" if kind == "macos" else "100 100 824 824"
    # sRGB filtering avoids banding in the dark gradient.
    defs = f"""
  <filter id="shadow" color-interpolation-filters="sRGB" x="-20%" y="-20%" width="140%" height="140%">
    <feGaussianBlur in="SourceAlpha" stdDeviation="14"/>
    <feOffset dy="12"/>
    <feComponentTransfer><feFuncA type="linear" slope="0.4"/></feComponentTransfer>
    <feMerge><feMergeNode/><feMergeNode in="SourceGraphic"/></feMerge>
  </filter>
  <linearGradient id="tile" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="{TILE_TOP}"/><stop offset="1" stop-color="{TILE_BOTTOM}"/>
  </linearGradient>
  <linearGradient id="rim" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#ffffff" stop-opacity="0.16"/>
    <stop offset="0.5" stop-color="#ffffff" stop-opacity="0.02"/>
    <stop offset="1" stop-color="#ffffff" stop-opacity="0.064"/>
  </linearGradient>"""
    if kind == "ios":
        # iOS applies its own corner mask.
        body = f'<rect x="100" y="100" width="824" height="824" fill="url(#tile)"/>{gang}'
    else:
        tile = squircle()
        shadow = ' filter="url(#shadow)"' if kind == "macos" else ""
        defs += f'\n  <clipPath id="tileClip"><path d="{tile}"/></clipPath>'
        body = (
            f'<path d="{tile}" fill="url(#tile)"{shadow}/>\n'
            f'<g clip-path="url(#tileClip)">{gang}</g>\n'
            f'<path d="{tile}" fill="none" stroke="url(#rim)" stroke-width="4"/>'
        )
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" width="1024" height="1024">\n'
        f"<defs>{defs}\n</defs>\n{body}\n</svg>\n"
    )


def render(source, target, size):
    subprocess.run(["rsvg-convert", "-w", str(size), "-h", str(size), "-o", str(target), str(source)], check=True)


def require_opaque(path):
    """App Store icons must not have an alpha channel. rsvg-convert omits it for opaque art."""
    if path.read_bytes()[25] != 2:  # IHDR colour type: 2 is RGB, 6 is RGBA
        sys.exit(f"{path}: the iOS icon must be opaque RGB")


def main():
    if shutil.which("rsvg-convert") is None:
        sys.exit("rsvg-convert not found: brew install librsvg")
    master = ASSETS / "agency-icon.svg"
    master.write_text(svg("macos"))
    render(master, ASSETS / "agency-icon.png", 1024)
    with tempfile.TemporaryDirectory() as scratch:
        for kind, name, size in [("mark", "agency-mark.png", 256), ("ios", "agency-icon-ios.png", 1024)]:
            source = pathlib.Path(scratch) / f"{kind}.svg"
            source.write_text(svg(kind))
            render(source, ASSETS / name, size)
    require_opaque(ASSETS / "agency-icon-ios.png")
    shutil.copyfile(ASSETS / "agency-icon-ios.png", IOS_APP_ICON)
    print("Rendered the Agency icons into assets/")


if __name__ == "__main__":
    main()
