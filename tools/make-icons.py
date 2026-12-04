#!/usr/bin/env python3
"""Generate DomLoader's icon assets from the source artwork.

Reads `assets/dom2.png` (a black line drawing on a transparent background),
crops it to what it draws and scales it to fill a square canvas, on a white
rounded-square tile that fills the whole canvas. The drawing is taller than
wide, so it fills the height edge to edge and the tile shows at the sides. The
tile is what keeps the black lines visible on a dark taskbar or title bar.
Produces:

  * assets/icon.png        - 1024x1024. Drives the eframe window icon and the
                              in-app logo (via `include_bytes!`).
  * assets/icon-macos.png  - the same drawing laid out as macOS app icons are
                              (Big Sur and later): a smaller tile with Apple's
                              continuous corners, a margin all round and a
                              soft shadow under it, so it sits in the Dock and
                              Launchpad like the other apps. Used by
                              tools/build-macos-app.sh for the .icns, and on
                              macOS as the window icon, which the Dock shows
                              while the app runs.
  * assets/icon.ico        - multi-size (16..256) ICO for the Windows exe
                              resource (via winresource).
  * assets/linux/domloader-<size>.png - the tile at the sizes of the
                              freedesktop icon theme, for the .deb and the
                              AppImage (tools/package-linux.sh).

Requires Pillow (an offline asset tool, not something CI or the build runs).

Usage:
    python3 tools/make-icons.py
"""

from __future__ import annotations

import pathlib

import math

from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCE = ROOT / "assets" / "dom2.png"
ASSETS = ROOT / "assets"

CANVAS = 1024
# Corner radius, as a fraction of the tile's side.
TILE_RADIUS = 0.18
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]

# Apple's macOS icon grid, on the 1024 canvas: the tile is 824 square and
# centred, which leaves 100 clear all round for its shadow.
MAC_TILE = 824
# The tile's outline: a superellipse |x|^n + |y|^n = 1, which with this n
# matches the continuous corners of Apple's own icons closely (a circular
# corner reads as a different, rounder shape beside them).
MAC_SUPERELLIPSE = 5.0
# How much of the tile the drawing fills: Apple's own icons keep their
# artwork inside about 85% of the tile.
MAC_ART = 0.86
# The shadow under the tile: dark, moved down and blurred, as in Apple's
# template.
MAC_SHADOW_ALPHA = 0.30
MAC_SHADOW_OFFSET = 10
MAC_SHADOW_BLUR = 14
# The tile's fill, top to bottom: white turning to a light grey, the
# faint light-from-above of macOS icons.
MAC_TOP = (255, 255, 255)
MAC_BOTTOM = (236, 237, 240)


def load_drawing(path: pathlib.Path) -> Image.Image:
    """The artwork, cropped to what it actually draws."""
    img = Image.open(path).convert("RGBA")
    bbox = img.getchannel("A").getbbox()
    if bbox is None:
        raise RuntimeError(f"{path} is fully transparent")
    cropped = img.crop(bbox)
    print(f"Drawing: {cropped.width}x{cropped.height} (from {img.width}x{img.height})")
    return cropped


def fit_centered(drawing: Image.Image, box: int) -> Image.Image:
    """A `box`x`box` transparent canvas with `drawing` scaled to fit, centered."""
    scale = min(box / drawing.width, box / drawing.height)
    size = (max(1, round(drawing.width * scale)), max(1, round(drawing.height * scale)))
    resized = drawing.resize(size, Image.LANCZOS)
    canvas = Image.new("RGBA", (box, box), (0, 0, 0, 0))
    canvas.paste(resized, ((box - resized.width) // 2, (box - resized.height) // 2), resized)
    return canvas


def rounded_rect_mask(size: int, radius: int) -> Image.Image:
    # Supersampled for a smooth, anti-aliased corner.
    scale = 4
    big = Image.new("L", (size * scale, size * scale), 0)
    ImageDraw.Draw(big).rounded_rectangle(
        (0, 0, size * scale - 1, size * scale - 1), radius=radius * scale, fill=255
    )
    return big.resize((size, size), Image.LANCZOS)


def make_tile(drawing: Image.Image, size: int) -> Image.Image:
    """A white rounded `size`x`size` square with the drawing fitted on it, no margin."""
    tile = Image.new("RGBA", (size, size), (255, 255, 255, 255))
    tile.alpha_composite(fit_centered(drawing, size))
    tile.putalpha(rounded_rect_mask(size, round(size * TILE_RADIUS)))
    return tile


def superellipse_mask(size: int, n: float) -> Image.Image:
    """A `size`x`size` mask of the superellipse |x|^n + |y|^n = 1 filling it."""
    scale = 4  # supersampled for a smooth edge
    big = size * scale
    r = big / 2
    points = []
    for i in range(720):
        t = 2 * math.pi * i / 720
        c, s = math.cos(t), math.sin(t)
        x = math.copysign(abs(c) ** (2 / n), c)
        y = math.copysign(abs(s) ** (2 / n), s)
        points.append((r + x * (r - 1), r + y * (r - 1)))
    mask = Image.new("L", (big, big), 0)
    ImageDraw.Draw(mask).polygon(points, fill=255)
    return mask.resize((size, size), Image.LANCZOS)


def vertical_gradient(size: int, top: tuple, bottom: tuple) -> Image.Image:
    """A `size`x`size` opaque image fading from `top` to `bottom`."""
    column = Image.new("RGBA", (1, size))
    for y in range(size):
        f = y / (size - 1)
        column.putpixel(
            (0, y), tuple(round(a + (b - a) * f) for a, b in zip(top, bottom)) + (255,)
        )
    return column.resize((size, size))


def make_macos_icon(drawing: Image.Image) -> Image.Image:
    """The drawing as a macOS app icon: on Apple's grid, with its shadow."""
    mask = superellipse_mask(MAC_TILE, MAC_SUPERELLIPSE)
    tile = vertical_gradient(MAC_TILE, MAC_TOP, MAC_BOTTOM)
    art = fit_centered(drawing, round(MAC_TILE * MAC_ART))
    offset = (MAC_TILE - art.width) // 2
    tile.alpha_composite(art, (offset, offset))
    tile.putalpha(mask)

    margin = (CANVAS - MAC_TILE) // 2
    shadow = Image.new("RGBA", (CANVAS, CANVAS), (0, 0, 0, 0))
    dark = Image.new("RGBA", (MAC_TILE, MAC_TILE), (0, 0, 0, round(255 * MAC_SHADOW_ALPHA)))
    shadow.paste(dark, (margin, margin + MAC_SHADOW_OFFSET), mask)
    shadow = shadow.filter(ImageFilter.GaussianBlur(MAC_SHADOW_BLUR))

    icon = Image.new("RGBA", (CANVAS, CANVAS), (0, 0, 0, 0))
    icon.alpha_composite(shadow)
    icon.alpha_composite(tile, (margin, margin))
    return icon


def make_ico(drawing: Image.Image, out_path: pathlib.Path) -> None:
    # Each size scaled straight from the source, not from a smaller frame.
    frames = [make_tile(drawing, s) for s in ICO_SIZES]
    frames[-1].save(out_path, format="ICO", append_images=frames[:-1], sizes=[(s, s) for s in ICO_SIZES])
    print(f"Wrote {out_path} ({', '.join(f'{s}x{s}' for s in ICO_SIZES)})")


LINUX_SIZES = (48, 128, 256, 512)


def make_linux_icons(drawing: Image.Image) -> None:
    out = ASSETS / "linux"
    out.mkdir(exist_ok=True)
    for size in LINUX_SIZES:
        path = out / f"domloader-{size}.png"
        make_tile(drawing, size).save(path)
        print(f"Wrote {path} ({size}x{size})")


def main() -> None:
    drawing = load_drawing(SOURCE)

    icon = make_tile(drawing, CANVAS)
    icon.save(ASSETS / "icon.png")
    print(f"Wrote {ASSETS / 'icon.png'} ({icon.width}x{icon.height})")

    mac = make_macos_icon(drawing)
    mac.save(ASSETS / "icon-macos.png")
    print(f"Wrote {ASSETS / 'icon-macos.png'} ({mac.width}x{mac.height})")

    make_ico(drawing, ASSETS / "icon.ico")

    make_linux_icons(drawing)


if __name__ == "__main__":
    main()
