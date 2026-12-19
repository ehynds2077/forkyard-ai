# Agency app icon

The icon is three pixel critters on a navy tile: one in sunglasses, one in a
propeller beanie, and one in headphones. `scripts/render-icons.py` draws it, and
its sprites and palette are the source of truth.

To change the icon, edit the script and run `python3 scripts/render-icons.py`
from the repository root. It needs `rsvg-convert` (`brew install librsvg`) and
rewrites these files:

- `agency-icon.svg`: vector master of the macOS icon.
- `agency-icon.png`: the 1024×1024 macOS app and Dock icon, with transparent
  margins. The app embeds it, and the installer and Preview build their ICNS
  from it.
- `agency-mark.png`: the tile alone, without margins or shadow. It is the brand
  mark in the sidebar header, welcome screen, and settings.
- `agency-icon-ios.png`: the opaque, full-bleed 1024×1024 iOS companion icon. iOS
  applies its own corner mask. The script also copies it to the asset catalog's
  `AppIcon.png`.

## Sidebar artwork

The sidebar designs are drawn in Figma. The Dashboard icon shares the mint spinner
with project and session rows.
The PNGs in `sidebar/` are 4× exports of the individual figures, header mark,
status indicators and Lucide icons. To refresh a PNG, export its SVG from Figma
and run `rsvg-convert -z 4 -o name.png name.svg`. The display sizes are in
`crates/agency-desktop/src/app/sidebar/agents/art.rs`.

The sidebar uses the Geist and Space Grotesk variable fonts from Google Fonts.
The font and Lucide licenses are in `sidebar/` alongside the assets.
