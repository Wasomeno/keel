# Keel Slipstream

The Slipstream bird is Keel’s mark. Use the metallic graphite tile in both light and dark contexts. Keep the wing opening transparent in single-color artwork.

## Source files

- `keel-slipstream.svg` contains the tile artwork and the paths for the UI mark.
- `png/keel-slipstream-1024.png` is the prepared macOS icon with its own transparency and padding.

## Exports

Run `python3 scripts/logo.py --all` from the repository root with Pillow installed. On macOS, `iconutil` builds the icon bundle. Without `--all`, the script updates only the desktop exports.

- The desktop bundle uses `assets/Keel.icns`. The README uses `assets/Keel.png`.
- Inside Keel, use `Icon::LogoKeel`. Its SVG uses the current text color for contrast.
- The website uses `website/assets/keel-slipstream.svg`, `favicon.ico`, and `apple-touch-icon.png`.

Edit the source artwork and regenerate the exports together.
