"""Turns the app's raw screenshots into the files the website and the Microsoft Store use.

Run: python .github/site/shots.py <raw folder> <out folder>
Reads <raw>/<screen>-<light|dark>.png (1920 x 1080, from the Screenshots workflow) and writes:
  <out>/site/<screen>-<theme>.webp  small copy for docs/shots/, what browsers load
  <out>/site/<screen>-<theme>.png   the same picture as PNG, for browsers without WebP
  <out>/store/<screen>-<theme>.png  full size for the Store listing (1920 x 1080 is one of its sizes)
Every file carries Mitun Manav as its author. Needs Pillow.
"""
import sys
from pathlib import Path

from PIL import Image, PngImagePlugin

AUTHOR = "Mitun Manav"
SITE_WIDTH = 1600  # wide enough for the page's picture frame on a sharp screen


def png_info(title):
    info = PngImagePlugin.PngInfo()
    info.add_text("Author", AUTHOR)
    info.add_text("Title", title)
    return info


def webp_exif(title):
    exif = Image.Exif()
    exif[0x013B] = AUTHOR  # Artist
    exif[0x010E] = title  # ImageDescription
    return exif.tobytes()


def main(raw, out):
    shots = sorted(Path(raw).glob("*.png"))
    if not shots:
        sys.exit(f"No pictures in {raw}")
    (Path(out) / "site").mkdir(parents=True, exist_ok=True)
    (Path(out) / "store").mkdir(parents=True, exist_ok=True)
    for shot in shots:
        title = f"Phone Backup, {shot.stem.replace('-', ' ')}"
        img = Image.open(shot).convert("RGB")
        img.save(Path(out) / "store" / shot.name, optimize=True, pnginfo=png_info(title))
        small = img.resize((SITE_WIDTH, round(img.height * SITE_WIDTH / img.width)), Image.LANCZOS)
        small.save(Path(out) / "site" / f"{shot.stem}.webp", quality=85, method=6, exif=webp_exif(title))
        small.save(Path(out) / "site" / shot.name, optimize=True, pnginfo=png_info(title))
        sizes = ", ".join(f"{p.name} {p.stat().st_size // 1024} KB" for p in sorted((Path(out) / "site").glob(shot.stem + ".*")))
        print(f"{shot.name}: {img.width} x {img.height}; {sizes}")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2])
