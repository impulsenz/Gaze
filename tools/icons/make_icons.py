#!/usr/bin/env python3
"""GAZE's icons, from the eye picture assets/gaze-eye.png (transparent
background; replace it to change the icon), or, with --drawn or without that
file, the older eye drawn from code. The eye picture is rendered from
assets/gaze-eye.svg (the cartoon eye of the sign-in picture) by any browser,
e.g. with Playwright: screenshot the SVG at 1024×1024 with a transparent background.

    python3 tools/icons/make_icons.py [--drawn]

Writes assets/gaze.ico (every exe: shortcut, taskbar, updater, watchdog) and
static/{icon-512,icon-192,icon,favicon,tray,icon-maskable,logo}.png (browser
tab, installed app, page header, tray, sign-in page) and
assets/watchdog-tray-{ok,warn,bad,off}.png (the watchdog's tray: the eye with
a coloured light for its state). Needs Pillow and numpy.
The eye: an almond body with a bevelled rim, a recess, a ring and a glass lens,
all centred; only the lens's glints sit off-centre, as light does.
"""
import os
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
S = 2048  # drawn this big, then scaled down
C = S / 2


def grid():
    y, x = np.mgrid[0:S, 0:S].astype(np.float32)
    return x + 0.5, y + 0.5


X, Y = grid()


def almond(a, b, cy=C):
    """Inside an almond of half-width a, half-height b (two circle arcs), soft-edged over 1.5 px."""
    r = (a * a + b * b) / (2 * b)
    d_top = np.hypot(X - C, Y - (cy + (r - b)))  # the upper arc's circle sits below
    d_bot = np.hypot(X - C, Y - (cy - (r - b)))
    inside = np.minimum(r - d_top, r - d_bot)
    return np.clip(inside / 1.5 + 0.5, 0, 1)


def disc(r, cx=C, cy=C):
    return np.clip((r - np.hypot(X - cx, Y - cy)) / 1.5 + 0.5, 0, 1)


def vgrad(top, bottom, y0, y1):
    """A vertical gradient of RGB colours (0..255) between rows y0 and y1."""
    t = np.clip((Y - y0) / (y1 - y0), 0, 1)[..., None]
    return np.array(top, np.float32) * (1 - t) + np.array(bottom, np.float32) * t


def rgrad(inner, outer, r, cx=C, cy=C):
    t = np.clip(np.hypot(X - cx, Y - cy) / r, 0, 1)[..., None]
    return np.array(inner, np.float32) * (1 - t) + np.array(outer, np.float32) * t


def over(img, colour, alpha):
    """Paint colour (H×W×3 or RGB) with alpha (H×W) over img (H×W×4, straight alpha)."""
    a = alpha[..., None]
    col = np.broadcast_to(np.asarray(colour, np.float32), img[..., :3].shape)
    out_a = a + img[..., 3:4] * (1 - a)
    rgb = (col * a + img[..., :3] * img[..., 3:4] * (1 - a)) / np.maximum(out_a, 1e-6)
    img[..., :3] = rgb
    img[..., 3:4] = out_a


def eye(shadow=True, small=False):
    img = np.zeros((S, S, 4), np.float32)
    a, b = 0.47 * S, 0.265 * S
    if shadow:
        sh = Image.fromarray((almond(a * 0.96, b * 0.9, C + 0.045 * S) * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(S * 0.025))
        over(img, (0, 0, 0), np.asarray(sh, np.float32) / 255 * 0.45)
    # Body: lit from above.
    body = almond(a, b)
    if small:
        # A light edge so the shape holds on a dark taskbar.
        over(img, (150, 156, 166), body)
        body = almond(a - 0.03 * S, b - 0.03 * S)
    over(img, vgrad((110, 115, 124) if small else (86, 90, 98), (14, 15, 18), C - b, C + b), body)
    # Its face, inset: the rim is the bevel left around it.
    face = almond(a - 0.022 * S, b - 0.02 * S)
    over(img, vgrad((52, 55, 61), (20, 21, 24), C - b, C + b), face)
    # The recess the lens sits in: dark at the top, catching light at the bottom.
    ra, rb = 0.355 * S, 0.165 * S
    over(img, vgrad((150, 154, 160), (40, 42, 46), C - rb, C + rb), almond(ra + 0.008 * S, rb + 0.008 * S))  # its lip
    over(img, vgrad((8, 9, 11), (38, 40, 44), C - rb, C + rb), almond(ra, rb))
    # The ring around the lens.
    over(img, (6, 7, 9), disc(0.172 * S))
    over(img, vgrad((96, 100, 108), (22, 23, 26), C - 0.165 * S, C + 0.165 * S), disc(0.165 * S))
    over(img, vgrad((30, 32, 36), (64, 67, 73), C - 0.135 * S, C + 0.135 * S), disc(0.135 * S))
    # The lens barrel and the glass.
    over(img, (5, 6, 8), disc(0.118 * S))
    over(img, vgrad((44, 46, 50), (14, 15, 17), C - 0.104 * S, C + 0.104 * S), disc(0.104 * S))
    glass = disc(0.086 * S)
    over(img, rgrad((38, 58, 92), (4, 6, 10), 0.086 * S), glass)
    ring = np.clip(1 - np.abs(np.hypot(X - C, Y - C) - 0.064 * S) / (0.009 * S), 0, 1)
    over(img, (176, 112, 62), ring * glass * 0.45)  # a warm coating reflection
    over(img, (2, 2, 4), disc(0.034 * S))
    # Glints: one bright, upper left; one faint, lower right.
    gl = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(gl)
    d.ellipse([C - 0.062 * S, C - 0.064 * S, C - 0.022 * S, C - 0.032 * S], fill=235)
    gl = np.asarray(gl.filter(ImageFilter.GaussianBlur(S * 0.004)), np.float32) / 255
    over(img, (255, 255, 255), gl * glass)
    g2 = Image.new("L", (S, S), 0)
    ImageDraw.Draw(g2).ellipse([C + 0.03 * S, C + 0.034 * S, C + 0.05 * S, C + 0.05 * S], fill=110)
    g2 = np.asarray(g2.filter(ImageFilter.GaussianBlur(S * 0.004)), np.float32) / 255
    over(img, (255, 255, 255), g2 * glass)
    # A soft sheen along the top of the body.
    sheen = almond(a - 0.03 * S, b - 0.03 * S, C - 0.012 * S) * (1 - almond(a - 0.03 * S, b - 0.045 * S, C + 0.004 * S))
    over(img, (255, 255, 255), sheen * np.clip((C - Y) / (0.2 * S), 0, 1) * 0.18)
    img[..., 3] *= 255
    return Image.fromarray(np.clip(img, 0, 255).astype(np.uint8), "RGBA")


def fit(im, size, scale=1.0, bg=None):
    """The eye scaled into a size×size square (scale: the share of the width it takes)."""
    box = im.getbbox()
    crop = im.crop(box)
    w = int(size * scale)
    h = max(1, round(crop.height * w / crop.width))
    small = crop.resize((w, h), Image.LANCZOS)
    out = Image.new("RGBA", (size, size), bg or (0, 0, 0, 0))
    out.alpha_composite(small, ((size - w) // 2, (size - h) // 2))
    return out


def logo(im):
    """The eye with GAZE under it (sign-in page), 382×298."""
    W, H = 382, 298
    out = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    e = im.crop(im.getbbox())
    w = 330
    e = e.resize((w, round(e.height * w / e.width)), Image.LANCZOS)
    out.alpha_composite(e, ((W - w) // 2, 6))
    font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 200)
    letters, track = "GAZE", 70
    widths = [font.getbbox(ch)[2] - font.getbbox(ch)[0] for ch in letters]
    tw = sum(widths) + track * (len(letters) - 1)
    big = Image.new("L", (tw + 40, 260), 0)
    d = ImageDraw.Draw(big)
    x = 20
    for ch, cw in zip(letters, widths):
        d.text((x - font.getbbox(ch)[0], 20), ch, font=font, fill=255)
        x += cw + track
    big = big.crop(big.getbbox())
    tw2 = 250
    th = round(big.height * tw2 / big.width)
    mask = big.resize((tw2, th), Image.LANCZOS)
    t = np.linspace(0, 1, th)[:, None]
    col = np.array([236, 239, 243]) * (1 - t[..., None]) + np.array([150, 155, 163]) * t[..., None]  # silver
    rgba = np.dstack([np.broadcast_to(col, (th, tw2, 3)), np.asarray(mask)]).astype(np.uint8)
    # A thin slate edge, so the silver letters read on a white page (day theme) too.
    edge = mask.filter(ImageFilter.MaxFilter(3)).filter(ImageFilter.GaussianBlur(0.6))
    edge_rgba = np.dstack([np.broadcast_to(np.array([104, 110, 122]), (th, tw2, 3)), np.asarray(edge)]).astype(np.uint8)
    out.alpha_composite(Image.fromarray(edge_rgba, "RGBA"), ((W - tw2) // 2, H - th - 14))
    out.alpha_composite(Image.fromarray(rgba, "RGBA"), ((W - tw2) // 2, H - th - 14))
    return out


def picture():
    """The eye picture, if there is one (and --drawn wasn't asked for)."""
    path = os.path.join(ROOT, "assets", "gaze-eye.png")
    if "--drawn" in sys.argv or not os.path.exists(path):
        return None
    im = Image.open(path).convert("RGBA")
    return im.crop(im.getbbox())


def main():
    pic = picture()
    big = pic if pic else eye()
    # Small sizes: the drawn eye without its shadow (it only blurs); the picture slightly sharpened.
    flat = pic.filter(ImageFilter.UnsharpMask(radius=1.2, percent=60, threshold=2)) if pic else eye(shadow=False, small=True)
    st = lambda n: os.path.join(ROOT, "static", n)
    fit(big, 512, 0.96).save(st("icon-512.png"))
    fit(big, 192, 0.96).save(st("icon-192.png"))
    fit(big, 256, 0.96).save(st("icon.png"))
    fit(flat, 64, 0.98).save(st("favicon.png"))
    fit(flat, 32, 1.0).save(st("tray.png"))
    # Android masks to a circle: the eye inside the middle 70%, on the page's dark colour.
    fit(big, 512, 0.7, (11, 15, 23, 255)).convert("RGB").save(st("icon-maskable.png"))
    logo(big).save(st("logo.png"))
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    frames = [fit(flat if n <= 48 else big, n, 0.98 if n <= 48 else 0.96) for n in sizes]
    frames[-1].save(os.path.join(ROOT, "assets", "gaze.ico"), sizes=[(n, n) for n in sizes], append_images=frames[:-1])
    # The watchdog's tray: the eye, with a light in the corner for how GAZE is (fine, warning, down, off).
    for name, rgb in [("ok", (34, 197, 94)), ("warn", (245, 158, 11)), ("bad", (239, 68, 68)), ("off", (120, 128, 140))]:
        big4 = fit(flat, 128, 1.0)
        d = ImageDraw.Draw(big4)
        d.ellipse([74, 74, 126, 126], fill=(16, 20, 31, 255))
        d.ellipse([82, 82, 118, 118], fill=rgb + (255,))
        big4.resize((32, 32), Image.LANCZOS).save(os.path.join(ROOT, "assets", f"watchdog-tray-{name}.png"))


if __name__ == "__main__":
    main()
