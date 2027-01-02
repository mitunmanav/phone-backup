"""Makes linux-icons.ttf, the icon font the Linux app ships, from Microsoft's Fluent UI System
Icons (MIT license, https://github.com/microsoft/fluentui-system-icons).

The app names its icons by the character Windows' own icon font (Segoe Fluent Icons) gives each
one. Windows has that font; Linux does not, and it may not be shipped. This keeps only the
Fluent icons the app uses, each under the character the app asks for, so the same text draws
the same icon on both systems.

    python3 assets/fonts/make-linux-icons.py FluentSystemIcons-Regular.ttf FluentSystemIcons-Regular.json

Both files are in the fonts folder of the Fluent repository. Needs fontTools (pip install
fonttools). A test fails when the app uses an icon this table lacks.
"""

import json
import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

# The character the app uses, and the Fluent icon drawn for it (ic_fluent_<name>_24_regular).
ICONS = {
    0xE706: "brightness_high",  # the screen stays on
    0xE70D: "chevron_down",
    0xE713: "settings",
    0xE714: "video",
    0xE716: "people",
    0xE717: "call",
    0xE71D: "apps",
    0xE72D: "share",
    0xE72E: "lock_closed",
    0xE736: "book_open",  # Read
    0xE73E: "checkmark",
    0xE740: "full_screen_maximize",
    0xE74D: "delete",
    0xE768: "play",
    0xE76B: "chevron_left",
    0xE76C: "chevron_right",
    0xE774: "globe",
    0xE777: "arrow_counterclockwise",  # test restore
    0xE77B: "person",  # contacts
    0xE787: "calendar_ltr",
    0xE7B8: "box",  # archive
    0xE7BA: "warning",
    0xE7F4: "tv",
    0xE838: "folder_open",
    0xE88E: "usb_stick",
    0xE895: "arrow_sync",  # check for updates
    0xE896: "arrow_download",
    0xE897: "question_circle",
    0xE8A5: "document",
    0xE8AC: "rename",
    0xE8B7: "folder",
    0xE8B9: "image",
    0xE8BD: "chat",  # messages
    0xE8C8: "copy",
    0xE8D6: "music_note_2",
    0xE8EA: "phone",
    0xE90F: "wrench",  # tools
    0xE917: "smartwatch",
    0xE91B: "image_multiple",  # photos
    0xE943: "code",
    0xE9D5: "task_list_ltr",
    0xE9D9: "bug",  # diagnostics
    0xEA18: "shield",
    0xEB9F: "image",
    0xEDE1: "arrow_export_ltr",
}

FAMILY = "Phone Backup Icons"


def centre(font: TTFont) -> None:
    """Puts every icon in the middle of its square. Fluent draws them there, but says each starts
    at its left edge, and a program that goes by that, as the app does, moves it there."""
    for name in font.getGlyphOrder():
        glyph = font["glyf"][name]
        if glyph.numberOfContours:
            width, _ = font["hmtx"][name]
            font["hmtx"][name] = (width, glyph.xMin)


def main(font_path: str, map_path: str) -> None:
    named = json.loads(Path(map_path).read_text())
    font = TTFont(font_path)
    cmap = font.getBestCmap()
    glyphs = {}
    for char, name in ICONS.items():
        key = f"ic_fluent_{name}_24_regular"
        if key not in named:
            sys.exit(f"The Fluent font has no {key}.")
        glyphs[char] = cmap[named[key]]

    options = subset.Options()
    options.notdef_outline = True
    options.name_IDs = [0, 1, 2, 3, 4, 5, 6, 13, 14]
    subsetter = subset.Subsetter(options)
    subsetter.populate(glyphs=sorted(set(glyphs.values())))
    subsetter.subset(font)

    for table in font["cmap"].tables:
        if table.isUnicode():
            table.cmap = dict(glyphs)
    names = font["name"]
    for record in list(names.names):
        if record.nameID in (1, 4, 16):
            names.setName(FAMILY, record.nameID, record.platformID, record.platEncID, record.langID)
        elif record.nameID in (3, 6):
            names.setName(FAMILY.replace(" ", ""), record.nameID, record.platformID, record.platEncID, record.langID)

    centre(font)
    out = Path(__file__).with_name("linux-icons.ttf")
    font.save(out)
    print(f"Saved {out}: {len(glyphs)} icons.")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2])
