#!/usr/bin/env python3
"""Post-process the self-hosted Space Grotesk woff2 (called by scripts/subset-fonts.sh).

- U+202F (narrow no-break space, French typography: « 20 % », « 79,90 € ») is missing from the
  upstream font: map it to the existing thin space glyph (U+2009) so it never falls back to another
  font.
- `varLib.instancer` keeps the default-instance names (« Space Grotesk Light ») although the file
  is clamped to weights 500-700: rename the family to « Space Grotesk » (Regular style names).

OFL-1.1 §2-5: this is a Modified Version; Space Grotesk declares no Reserved Font Name.
Usage: python3 -I scripts/fix-font-metadata.py <space-grotesk.woff2>
"""
import sys

from fontTools.ttLib import TTFont


def main(path: str) -> None:
    font = TTFont(path)
    thin = font.getBestCmap().get(0x2009)
    if thin is None:
        sys.exit("U+2009 missing: cannot map U+202F")
    for table in font["cmap"].tables:
        if table.isUnicode():
            table.cmap.setdefault(0x202F, thin)
    names = {
        1: "Space Grotesk",
        2: "Regular",
        3: "2.000;FK;SpaceGrotesk-Variable",
        4: "Space Grotesk",
        6: "SpaceGrotesk-Variable",
        16: "Space Grotesk",
        17: "Regular",
    }
    name_table = font["name"]
    for record in list(name_table.names):
        if record.nameID in names:
            record.string = names[record.nameID]
    font.save(path)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
