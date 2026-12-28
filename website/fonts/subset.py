# /// script
# requires-python = ">=3.12"
# dependencies = ["fonttools[woff]==4.60.1"]
# ///
"""Make the fonts of this folder from what their authors publish: subset.py FOLDER, where FOLDER
holds the TrueType files of GFS Neohellenic (fonts.google.com/specimen/GFS+Neohellenic) and of
Iosevka Fixed SS08 34.10.0 (PkgTTF-Unhinted-IosevkaFixedSS08, github.com/be5invis/Iosevka)."""

import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

HERE = Path(__file__).parent
RANGES = [(0x20, 0x17F), (0x370, 0x3FF), (0x1F00, 0x1FFF), (0x2010, 0x205E), (0x2070, 0x209F),
          (0x20D0, 0x20DC), (0x2190, 0x23FF), (0x2500, 0x25FF), (0x276F, 0x276F), (0x27C0, 0x2AFF)]

# Its licence reserves the name of GFS Neohellenic, so that one is compressed and not cut.
for style in ("", "Bold", "Italic"):
    font = TTFont(Path(sys.argv[1]) / f"GFSNeohellenic{style}.ttf")
    font.flavor = "woff2"
    font.save(HERE / f"GFSNeohellenic{style}.woff2")

for style in ("Regular", "Bold", "Italic"):
    font = TTFont(Path(sys.argv[1]) / f"IosevkaFixedSS08-{style}.ttf")
    options = subset.Options(layout_features=["ccmp", "mark", "mkmk"])
    cut = subset.Subsetter(options)
    cut.populate(unicodes=[code for first, last in RANGES for code in range(first, last + 1)])
    cut.subset(font)
    for table in font["cmap"].tables:
        if table.isUnicode():
            table.cmap[0x27F6] = table.cmap[0x2192]  # the long arrow, which it lacks, in one cell
    font.flavor = "woff2"
    font.save(HERE / f"IosevkaFixedSS08-{style}.woff2")
