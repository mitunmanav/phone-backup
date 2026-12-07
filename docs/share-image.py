"""Draws share.png, the picture a link to the website shows in chats and on social sites.

The courier from the app carries a box from the phone to the PC, under the app's name.
Run it again after a rename: python docs/share-image.py "New name"
Needs Pillow, fontTools and brotli (pip install pillow fonttools brotli). Not served by the site.
"""

import io
import sys
from pathlib import Path

from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFont, PngImagePlugin

HERE = Path(__file__).parent
NAME = sys.argv[1] if len(sys.argv) > 1 else "Phone Backup"
LINE = "Your Android phone, copied to your PC"
W, H, P = 1200, 630, 8  # P: one pixel of the art, in real pixels

# The site's light colors (site.css :root).
C = {"bg": "#F5F5F5", "sky": "#DFE8EF", "ground": "#CFC6B8", "ink": "#141414", "muted": "#5C5C5C",
     "accent": "#A5531E", "deep": "#6E3412", "surface": "#FFFFFF", "cloud": "#FFFFFF",
     "jacket": "#2F3440", "pants": "#4A4D55", "skin": "#E8B996"}
INK = {"C": C["accent"], "S": C["skin"], "K": C["ink"], "J": C["jacket"], "P": C["pants"], "F": C["ink"],
       "I": C["ink"], "A": C["accent"], "D": C["deep"], "B": C["surface"], "G": C["ground"], "W": C["cloud"]}

# The same art as docs/pixel.js.
HEAD = ["..CCCC..", "..CCCCCC", "..SSSS..", "..SSKS..", "..SSSS.."]
ARMS_UP = [".JJJJJJ.", ".JJJJJJ.", "..JJJJ.."]
LEGS = ["..P..P..", "..F..F.."]
BOX = ["AAAAAA", "AAAAAA", "DDDDDD", "AAAAAA", "AAAAAA"]
CLOUD = ["................", "......WWWW......", "....WWWWWWWW....", "..WWWWWWWWWWWWW.", ".WWWWWWWWWWWWWWW", "..WWWWWWWWWWWW.."]
PHONE = ["IIIIIIIIIIII", "IBBBBBBBBBBI", "IBAAAAAABBBI", "IBBBBBBBBBBI", "IBAAAABBBBBI", "IBBBBBBBBBBI",
         "IBAAAAAAABBI", "IBBBBBBBBBBI", "IBAAABBBBBBI", "IBBBBBBBBBBI", "IBBBBBBBBBBI", "IBBBBBBBBBBI",
         "IBBBBBBBBBBI", "IIIIIIIIIIII", "IIIIIBBIIIII", "IIIIIIIIIIII"]


def art(d, rows, x, y, p=P):
    for j, row in enumerate(rows):
        for i, c in enumerate(row):
            if c != ".":
                d.rectangle([x + i * p, y + j * p, x + (i + 1) * p - 1, y + (j + 1) * p - 1], fill=INK[c])


def pc(d, x, y, p=P):
    rows = ["I" * 24]
    for _ in range(7):
        rows += ["I" + "G" * 22 + "I"] * 2 + ["I" * 24]
    art(d, rows, x, y, p)
    # Boxes on the shelves, about half full, as in the app.
    for k, w in enumerate([3, 6, 3, 3, 4, 4, 4]):
        for i in range(max(1, 21 // (w + 1) * (7 - k) // 7)):
            bx, by = x + (2 + i * (w + 1)) * p, y + (1 + k * 3) * p
            d.rectangle([bx, by, bx + w * p - 1, by + 2 * p - 1], fill=C["accent"])


def font(px):
    f = TTFont(HERE / "fonts" / "pixelify-sans.woff2")
    f.flavor = None
    buf = io.BytesIO()
    f.save(buf)
    buf.seek(0)
    return ImageFont.truetype(buf, px)


img = Image.new("RGB", (W, H), C["sky"])
d = ImageDraw.Draw(img)
ground = H - 120
d.rectangle([0, ground, W, H], fill=C["ground"])
d.rectangle([0, ground, W, ground + 7], fill=C["ink"])
art(d, CLOUD, 640, 60, 6)
art(d, CLOUD, 900, 150, 6)

d.text((72, 70), NAME, font=font(112), fill=C["ink"])
d.text((76, 210), LINE, font=font(44), fill=C["muted"])

phone_x, pc_x = 72, W - 72 - 24 * P
art(d, PHONE, phone_x, ground - 16 * P, P)
d.rectangle([phone_x + 12 * P, ground - P, pc_x - 1, ground - 1], fill=C["accent"])
pc(d, pc_x, ground - 22 * P)
# The courier, halfway along the cable, carrying a box.
cx, cy = (phone_x + pc_x) // 2, ground - 16 * P
art(d, BOX, cx + P, cy)
art(d, ["S......S"], cx, cy + 5 * P)
art(d, HEAD, cx, cy + 6 * P)
art(d, ARMS_UP, cx, cy + 11 * P)
art(d, LEGS, cx, cy + 14 * P)

meta = PngImagePlugin.PngInfo()
meta.add_text("Author", "Mitun Manav")
meta.add_text("Title", f"{NAME}: {LINE}")
img.save(HERE / "share.png", pnginfo=meta, optimize=True)
