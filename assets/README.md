# Forkyard artwork

Everything here is exported from the Forkyard design file, apart from the fonts
and the Lucide icons.

## App icon

The icon is a forklift carrying a crate, on a graphite tile. `icon/tile.svg` is
the export of the tile, which fills its 1024px box. To change the icon, export
the tile again over that file and run `python3 scripts/render-icons.py` from the
repository root. It needs `rsvg-convert` (`brew install librsvg`) and rewrites
these files:

- `forkyard-icon.svg`: vector master of the macOS icon.
- `forkyard-icon.png`: the 1024×1024 macOS app and Dock icon, with transparent
  margins and a shadow. The app embeds it, and the installer and Preview build
  their ICNS from it.
- `forkyard-icon-ios.png`: the opaque, full-bleed 1024×1024 iOS companion icon. iOS
  applies its own corner mask. The script also copies it to the asset catalog's
  `AppIcon.png`.

## In the window

- `logo/`: the forklift mark for the sidebar header, dialogs and Settings, as SVG
  exports and 4× PNGs. Its yellow is deeper in the Day shift, so there are two.
- `factory/`: the factory floor on the dashboard and at the foot of the sidebar,
  at 2×. The background has a night and a day sky. The moving parts and the
  repeatable window bay are in `crates/forkyard-desktop/src/shared/factory.rs`.
  The dashboard adds workstations and live figures in
  `crates/forkyard-desktop/src/app/dashboard/floor.rs`.
- `agents/`: the three pixel figures that stand for agents, at 6×.
- `icons/`: Lucide icons at 4×, with their license.
- `fonts/`: Geist for text and IBM Plex Mono for labels, counts and code, each
  with its license.

To refresh a PNG, export its SVG from the design file and run
`rsvg-convert -z 4 -o name.png name.svg` (`-z 6` for the figures, `-z 2` for the
factory). The sizes
they are drawn at are in `crates/forkyard-desktop/src/shared/art.rs`.
