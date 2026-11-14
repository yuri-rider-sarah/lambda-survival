#!/usr/bin/env python3
"""Converts hand-written pixel art (assets/textures/src/*.txt) into PNG textures.

Textures are 16×16, except in skin.txt: player skins, 64×64, laid out as Minecraft's.

Source format:

    # comment
    palette <name>            a shared palette, usable by several textures
      <char> <RRGGBB[AA]>     one entry per line; `.` is always fully transparent
    texture <name> [<palette>]
      <char> <RRGGBB[AA]>     optional extra/overriding entries
      <16 rows of 16 chars>

Usage: python3 tools/pixelart.py [--sheet out.png]
Writes assets/textures/<dir>/<name>.png for every texture in assets/textures/src/<dir>.txt.
The sheet shows each texture tiled 3×3 to make repetition visible (skins once, untiled).
"""

import re
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent / "assets" / "textures"
N = 16
# Texture size by source file, where not N.
SIZES = {"skin": 64}
COLOR = re.compile(r"^\s+(\S)\s+([0-9a-fA-F]{6}(?:[0-9a-fA-F]{2})?)\s*$")


def parse(path, n):
    palettes, textures = {}, {}
    current, kind = None, None
    for lineno, raw in enumerate(path.read_text().splitlines(), 1):
        line = raw.split("#", 1)[0].rstrip() if not raw.lstrip().startswith("#") else ""
        if not line.strip():
            continue
        where = f"{path.name}:{lineno}"
        words = line.split()
        if words[0] in ("palette", "texture") and not line.startswith(" "):
            kind, name = words[0], words[1]
            if kind == "palette":
                current = palettes.setdefault(name, {".": (0, 0, 0, 0)})
            else:
                base = dict(palettes[words[2]]) if len(words) > 2 else {".": (0, 0, 0, 0)}
                current = textures[name] = {"colors": base, "rows": [], "where": where}
            continue
        m = COLOR.match(line)
        if m:
            h = m.group(2)
            rgba = tuple(int(h[i:i + 2], 16) for i in range(0, len(h), 2))
            rgba = rgba if len(rgba) == 4 else rgba + (255,)
            (current if kind == "palette" else current["colors"])[m.group(1)] = rgba
            continue
        if kind != "texture":
            raise SystemExit(f"{where}: pixel row outside a texture")
        row = line.strip()
        if len(row) != n:
            raise SystemExit(f"{where}: row has {len(row)} pixels, expected {n}")
        current["rows"].append(row)
    for name, t in textures.items():
        if len(t["rows"]) != n:
            raise SystemExit(f"{t['where']}: texture `{name}` has {len(t['rows'])} rows, expected {n}")
        for row in t["rows"]:
            for ch in row:
                if ch not in t["colors"]:
                    raise SystemExit(f"{t['where']}: texture `{name}` uses undefined colour `{ch}`")
    return textures


def render(t):
    n = len(t["rows"])
    img = Image.new("RGBA", (n, n))
    for y, row in enumerate(t["rows"]):
        for x, ch in enumerate(row):
            img.putpixel((x, y), t["colors"][ch])
    return img


def main():
    args = sys.argv[1:]
    sheet = args[args.index("--sheet") + 1] if "--sheet" in args else None
    images = {}
    for src in sorted((ROOT / "src").glob("*.txt")):
        out = ROOT / src.stem
        out.mkdir(exist_ok=True)
        for name, t in parse(src, SIZES.get(src.stem, N)).items():
            img = render(t)
            img.save(out / f"{name}.png")
            images[name] = img
    if sheet:
        cols, scale, tiles = 6, 4, 3
        cell = N * tiles * scale + 8
        rows = (len(images) + cols - 1) // cols
        s = Image.new("RGBA", (cols * cell, rows * cell), (60, 60, 60, 255))
        for i, img in enumerate(images.values()):
            tile = Image.new("RGBA", (N * tiles, N * tiles))
            if img.width == N:
                for ty in range(tiles):
                    for tx in range(tiles):
                        tile.paste(img, (tx * N, ty * N))
            else:
                tile.paste(img.resize((N * tiles,) * 2, Image.NEAREST), (0, 0))
            tile = tile.resize((N * tiles * scale,) * 2, Image.NEAREST)
            s.alpha_composite(tile, ((i % cols) * cell + 4, (i // cols) * cell + 4))
        s.save(sheet)
    print(f"wrote {len(images)} textures")


if __name__ == "__main__":
    main()
