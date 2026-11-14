#!/usr/bin/env python3
"""Converts a Minecraft skin into the game's skin format.

The game's skins (assets/textures/skin/, drawn by the client's `render/figures.rs`) are 64×64
and laid out as Minecraft's, but with only the base layer, and classic 4-pixel-wide arms.
Minecraft skins come as:

- legacy 64×32: no separate left arm and leg (they mirror the right ones), and only the head's
  overlay (the hat);
- modern 64×64: separate left limbs, and an overlay layer over every part (hat, jacket,
  sleeves, trousers), with classic (4-pixel) or slim (3-pixel) arms.

The conversion paints each overlay over the base layer beneath it (the overlay's slight
offset from the body is lost), makes the base layer opaque (as Minecraft draws it), widens slim
arms to 4 pixels by doubling the middle column of their front, back, top and bottom, and
mirrors the right limbs onto the left ones for legacy skins.

Usage: python3 tools/skinconvert.py <minecraft-skin.png> <out.png> [--slim | --classic]
Slim arms are detected (Minecraft leaves part of the arm area empty for them); --slim or
--classic overrides the guess.
"""

import sys

from PIL import Image, ImageOps

# A box's size in pixels: width, height, depth.
HEAD = (8, 8, 8)
BODY = (8, 12, 4)
LIMB = (4, 12, 4)
SLIM_ARM = (3, 12, 4)

# Each part: (box, base layer corner, overlay corner) in a modern skin. Arms are classic here;
# slim arms have the same corners.
PARTS = {
    "head": (HEAD, (0, 0), (32, 0)),
    "body": (BODY, (16, 16), (16, 32)),
    "right_arm": (LIMB, (40, 16), (40, 32)),
    "left_arm": (LIMB, (32, 48), (48, 48)),
    "right_leg": (LIMB, (0, 16), (0, 32)),
    "left_leg": (LIMB, (16, 48), (0, 48)),
}
ARMS = ("right_arm", "left_arm")
# Legacy skins' left limbs mirror these.
MIRRORED = {"left_arm": "right_arm", "left_leg": "right_leg"}


def faces(corner, box):
    """Where a box's faces are, unfolded from `corner`: name -> (left, top, width, height)."""
    (u, v), (w, h, d) = corner, box
    return {
        "top": (u + d, v, w, d),
        "bottom": (u + d + w, v, w, d),
        "right": (u, v + d, d, h),
        "front": (u + d, v + d, w, h),
        "left": (u + d + w, v + d, d, h),
        "back": (u + 2 * d + w, v + d, w, h),
    }


def crop(img, rect):
    x, y, w, h = rect
    return img.crop((x, y, x + w, y + h))


def widen(face, width):
    """Doubles middle columns until the face is `width` wide."""
    while face.width < width:
        mid = face.width // 2
        out = Image.new("RGBA", (face.width + 1, face.height))
        out.paste(face.crop((0, 0, mid + 1, face.height)), (0, 0))
        out.paste(face.crop((mid, 0, face.width, face.height)), (mid + 1, 0))
        face = out
    return face


def is_slim(skin):
    """Minecraft leaves the last column of the right arm's back empty in slim skins."""
    return all(skin.getpixel((55, y))[3] == 0 for y in range(20, 32))


def clear_solid_hat(skin):
    """Legacy skins' hat area is often painted solid by mistake; Minecraft ignores it then."""
    hat = skin.crop((32, 0, 64, 16))
    if hat.getchannel("A").getextrema() == (255, 255):
        skin.paste(Image.new("RGBA", hat.size), (32, 0))


def part_faces(skin, part, legacy, slim):
    """A part's faces, overlay painted over base, base made opaque, as the game lays them out."""
    box, base_corner, overlay_corner = PARTS[part]
    if legacy and part in MIRRORED:
        # The right limb, seen in a mirror: each face flipped, and the sides swapped.
        right = part_faces(skin, MIRRORED[part], legacy, slim)
        swap = {"right": "left", "left": "right"}
        return {name: ImageOps.mirror(right[swap.get(name, name)]) for name in right}
    source_box = SLIM_ARM if slim and part in ARMS else box
    base = faces(base_corner, source_box)
    overlay = faces(overlay_corner, source_box)
    out = {}
    for name, rect in base.items():
        face = crop(skin, rect)
        face.putalpha(255)
        if not legacy or part == "head":
            face.alpha_composite(crop(skin, overlay[name]))
        out[name] = widen(face, faces(base_corner, box)[name][2])
    return out


def convert(skin, slim=None):
    skin = skin.convert("RGBA")
    if skin.size not in ((64, 64), (64, 32)):
        raise SystemExit(f"a Minecraft skin is 64×64 or 64×32, not {skin.width}×{skin.height}")
    legacy = skin.height == 32
    if legacy:
        clear_solid_hat(skin)
        slim = False
    elif slim is None:
        slim = is_slim(skin)
    out = Image.new("RGBA", (64, 64))
    for part, (box, corner, _) in PARTS.items():
        rects = faces(corner, box)
        for name, face in part_faces(skin, part, legacy, slim).items():
            x, y, _, _ = rects[name]
            out.paste(face, (x, y))
    return out, legacy, slim


def main():
    args = sys.argv[1:]
    slim = True if "--slim" in args else False if "--classic" in args else None
    paths = [a for a in args if not a.startswith("--")]
    if len(paths) != 2:
        raise SystemExit(__doc__.strip().split("\n\n")[-1])
    out, legacy, slim = convert(Image.open(paths[0]), slim)
    out.save(paths[1])
    kind = "legacy 64×32" if legacy else "slim-armed 64×64" if slim else "classic 64×64"
    print(f"converted a {kind} skin to {paths[1]}")


if __name__ == "__main__":
    main()
