#!/usr/bin/env python3
"""GAZE's icons, from the cat's head assets/gaze-cat.png (transparent
background, so it stands on the day and the night theme; replace it to change
the icon).

    python3 tools/icons/make_icons.py

Writes assets/gaze.ico (every exe: shortcut, taskbar, updater, watchdog) and
static/{icon-512,icon-192,icon,favicon,tray,icon-maskable}.png (browser
tab, installed app, page header, tray) and
assets/watchdog-tray-{ok,warn,bad,off}.png (the watchdog's tray: the cat with
a coloured light for its state). Needs Pillow.
"""
import os

from PIL import Image, ImageDraw, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def fit(im, size, scale=1.0, bg=None):
    """The picture scaled into a size×size square (scale: the share of it that its longer side takes)."""
    k = size * scale / max(im.size)
    small = im.resize((max(1, round(im.width * k)), max(1, round(im.height * k))), Image.LANCZOS)
    out = Image.new("RGBA", (size, size), bg or (0, 0, 0, 0))
    out.alpha_composite(small, ((size - small.width) // 2, (size - small.height) // 2))
    return out


def main():
    big = Image.open(os.path.join(ROOT, "assets", "gaze-cat.png")).convert("RGBA")
    big = big.crop(big.getbbox())
    # Small sizes: slightly sharpened.
    flat = big.filter(ImageFilter.UnsharpMask(radius=1.2, percent=60, threshold=2))
    st = lambda n: os.path.join(ROOT, "static", n)
    fit(big, 512, 0.96).save(st("icon-512.png"))
    fit(big, 192, 0.96).save(st("icon-192.png"))
    fit(big, 256, 0.96).save(st("icon.png"))
    fit(flat, 64, 0.98).save(st("favicon.png"))
    fit(flat, 32, 1.0).save(st("tray.png"))
    # Android masks to a circle: the cat inside the middle 70%, on the page's dark colour.
    fit(big, 512, 0.7, (11, 15, 23, 255)).convert("RGB").save(st("icon-maskable.png"))
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    frames = [fit(flat if n <= 48 else big, n, 0.98 if n <= 48 else 0.96) for n in sizes]
    frames[-1].save(os.path.join(ROOT, "assets", "gaze.ico"), sizes=[(n, n) for n in sizes], append_images=frames[:-1])
    # The watchdog's tray: the cat, with a light in the corner for how GAZE is (fine, warning, down, off).
    for name, rgb in [("ok", (34, 197, 94)), ("warn", (245, 158, 11)), ("bad", (239, 68, 68)), ("off", (120, 128, 140))]:
        big4 = fit(flat, 128, 1.0)
        d = ImageDraw.Draw(big4)
        d.ellipse([74, 74, 126, 126], fill=(16, 20, 31, 255))
        d.ellipse([82, 82, 118, 118], fill=rgb + (255,))
        big4.resize((32, 32), Image.LANCZOS).save(os.path.join(ROOT, "assets", f"watchdog-tray-{name}.png"))


if __name__ == "__main__":
    main()
