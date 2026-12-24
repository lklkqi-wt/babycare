"""Draws the app icon (a little sprout on a forest-green tile) with Pillow.

Usage: python scripts/make_icons.py
"""
from pathlib import Path
import math
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "icons"
OUT.mkdir(parents=True, exist_ok=True)
SCALE = 2
SIZE = 1024 * SCALE


def bezier(p0, p1, p2, p3, steps=80):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1 - t
        x = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
        pts.append((x * SCALE, y * SCALE))
    return pts


def leaf_polygon(base, c1, c2, tip, b1, b2):
    upper = bezier(base, c1, c2, tip, 60)
    lower = bezier(tip, b1, b2, base, 60)
    return upper + lower[1:-1]


def rounded_mask(size, radius):
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size - 1, size - 1), radius=radius * SCALE, fill=255)
    return mask


def stroke(overlay, points, width, color):
    """Round-capped stroke without self-intersection artifacts."""
    d = ImageDraw.Draw(overlay)
    radius = width / 2
    for x, y in points:
        d.ellipse((x - radius, y - radius, x + radius, y + radius), fill=color)


def draw_leaf(layer, base, c1, c2, tip, b1, b2, color, vein_color):
    points = leaf_polygon(base, c1, c2, tip, b1, b2)
    leaf_layer = Image.new("RGBA", layer.size, (0, 0, 0, 0))
    ImageDraw.Draw(leaf_layer).polygon(points, fill=color)
    rib_overlay = Image.new("RGBA", layer.size, (0, 0, 0, 0))
    rib_end = (base[0] * 0.09 + tip[0] * 0.91, base[1] * 0.09 + tip[1] * 0.91)
    c_rib1 = ((base[0] + tip[0]) / 2 + (c1[0] - base[0]) * 0.28, (base[1] + tip[1]) / 2 + (c1[1] - base[1]) * 0.28)
    c_rib2 = ((base[0] + tip[0]) / 2 + (c2[0] - tip[0]) * 0.28, (base[1] + tip[1]) / 2 + (c2[1] - tip[1]) * 0.28)
    stroke(rib_overlay, bezier(base, c_rib1, c_rib2, rib_end, 260), 6 * SCALE, vein_color)
    return Image.alpha_composite(layer, Image.alpha_composite(leaf_layer, rib_overlay))


def main():
    # Forest-green gradient with a soft light from the upper-left.
    yy, xx = np.mgrid[0:SIZE, 0:SIZE].astype(np.float32)
    t = np.clip((xx / SIZE) * 0.38 + (yy / SIZE) * 0.62, 0, 1)
    top = np.array([36, 110, 96], dtype=np.float32)
    bottom = np.array([15, 55, 51], dtype=np.float32)
    rgb = top[None, None, :] * (1 - t[..., None]) + bottom[None, None, :] * t[..., None]
    glow = np.exp(-(((xx / SIZE - 0.2) ** 2 + (yy / SIZE - 0.1) ** 2) / 0.085))
    rgb = np.clip(rgb + glow[..., None] * np.array([18, 26, 18]), 0, 255).astype(np.uint8)
    bg = Image.fromarray(np.dstack([rgb, np.full((SIZE, SIZE), 255, dtype=np.uint8)]), "RGBA")

    deco = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    dd = ImageDraw.Draw(deco)
    # translucent rings and sparkles
    dd.ellipse((20 * SCALE, 650 * SCALE, 610 * SCALE, 1220 * SCALE), outline=(244, 232, 205, 28), width=26 * SCALE)
    dd.ellipse((680 * SCALE, 800 * SCALE, 1110 * SCALE, 1230 * SCALE), outline=(244, 232, 205, 18), width=20 * SCALE)
    dd.ellipse((118 * SCALE, 186 * SCALE, 152 * SCALE, 220 * SCALE), fill=(246, 230, 200, 120))
    dd.ellipse((892 * SCALE, 300 * SCALE, 918 * SCALE, 326 * SCALE), fill=(246, 230, 200, 100))
    dd.ellipse((160 * SCALE, 850 * SCALE, 196 * SCALE, 886 * SCALE), fill=(246, 230, 200, 80))
    bg = Image.alpha_composite(bg, deco)

    art = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    d = ImageDraw.Draw(art)

    # warm sun behind the right leaf
    sun_glow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(sun_glow).ellipse((720 * SCALE, 100 * SCALE, 920 * SCALE, 300 * SCALE), fill=(250, 209, 121, 95))
    sun_glow = sun_glow.filter(ImageFilter.GaussianBlur(26 * SCALE))
    art = Image.alpha_composite(art, sun_glow)
    d = ImageDraw.Draw(art)
    d.ellipse((768 * SCALE, 148 * SCALE, 872 * SCALE, 252 * SCALE), fill=(246, 207, 120, 255))
    # little highlight on the sun
    d.ellipse((787 * SCALE, 164 * SCALE, 816 * SCALE, 193 * SCALE), fill=(255, 240, 191, 190))

    # stem: laid down as densely sampled round brush strokes for a clean edge
    stem_overlay = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    stem = bezier((512, 808), (494, 690), (538, 566), (506, 430), 160)
    stroke(stem_overlay, stem, 42 * SCALE, (247, 232, 202, 255))
    art = Image.alpha_composite(art, stem_overlay)

    # left leaf (peach) and right leaf (mint)
    art = draw_leaf(
        art,
        base=(502, 650), c1=(384, 638), c2=(272, 528), tip=(228, 372),
        b1=(352, 392), b2=(456, 490),
        color=(244, 176, 145, 255), vein_color=(255, 224, 202, 190),
    )
    art = draw_leaf(
        art,
        base=(512, 548), c1=(606, 532), c2=(728, 438), tip=(806, 264),
        b1=(684, 300), b2=(580, 398),
        color=(154, 219, 195, 255), vein_color=(217, 247, 235, 180),
    )
    d = ImageDraw.Draw(art)

    # tiny seed at the base
    d.ellipse((460 * SCALE, 752 * SCALE, 564 * SCALE, 856 * SCALE), fill=(245, 202, 115, 255))
    d.ellipse((480 * SCALE, 772 * SCALE, 511 * SCALE, 803 * SCALE), fill=(255, 235, 177, 210))

    bg = Image.alpha_composite(bg, art)
    mask = rounded_mask(SIZE, 218)
    bg.putalpha(mask)

    master = bg.resize((1024, 1024), Image.Resampling.LANCZOS)
    master.save(OUT / "icon.png")
    for name, size in [("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256), ("icon-512.png", 512)]:
        master.resize((size, size), Image.Resampling.LANCZOS).save(OUT / name)
    master.resize((256, 256), Image.Resampling.LANCZOS).save(
        OUT / "icon.ico",
        format="ICO",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    print("icons written to", OUT)


if __name__ == "__main__":
    main()
