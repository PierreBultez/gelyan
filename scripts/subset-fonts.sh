#!/usr/bin/env bash
# Rebuild the self-hosted storefront fonts (docs/design/kopang/README.md §3, docs/third-party-assets.md).
#
#   bash scripts/subset-fonts.sh <Inter-VariableFont_opsz,wght.ttf> <SpaceGrotesk-VariableFont_wght.ttf>
#
# Input: the raw Google Fonts downloads (OFL-1.1), never committed. Output: Latin-subset variable
# woff2 files clamped to the Design System weights, written to apps/storefront-angular/public/fonts/.
# Tooling: fontTools + brotli (Python, MIT) installed on the developer machine — NOT an npm or
# runtime dependency of Gelyan.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

INTER_SRC="${1:?path to Inter-VariableFont_opsz,wght.ttf}"
SG_SRC="${2:?path to SpaceGrotesk-VariableFont_wght.ttf}"
OUT=apps/storefront-angular/public/fonts
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

command -v fonttools >/dev/null && command -v pyftsubset >/dev/null ||
  { echo "Install fontTools + brotli first: pip install fonttools brotli" >&2; exit 1; }

UNICODES="U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD"
FEATURES="kern,liga,calt,tnum,case,ccmp,locl,mark,mkmk"

fonttools varLib.instancer "$INTER_SRC" wght=400:600 opsz=14:32 -o "$TMP/inter.ttf" -q
pyftsubset "$TMP/inter.ttf" --unicodes="$UNICODES" --layout-features="$FEATURES" \
  --flavor=woff2 --output-file="$OUT/inter-latin-wght-400-600.woff2"

fonttools varLib.instancer "$SG_SRC" wght=500:700 -o "$TMP/sg.ttf" -q
pyftsubset "$TMP/sg.ttf" --unicodes="$UNICODES" --layout-features="$FEATURES" \
  --flavor=woff2 --output-file="$OUT/space-grotesk-latin-wght-500-700.woff2"

# U+202F → thin space glyph and family names without « Light » (see the script's docstring).
python3 -I scripts/fix-font-metadata.py "$OUT/space-grotesk-latin-wght-500-700.woff2"

ls -l "$OUT"/*.woff2
