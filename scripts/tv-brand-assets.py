"""Builds the Apple TV brand assets (layered app icon and top shelf) from the layers of
apple/App/AppIcon.icon, because tvOS still needs image stacks (M5 phase 5).

    uv run --no-project --with pillow python -I scripts/tv-brand-assets.py

Back: the light background, Middle: the graphite "S" with its contour lines and champagne index
line, Front: the champagne clapperboard (Symaira icon style K1v2, the Default appearance of
icon.json); the same placement as the iPhone and Mac icon, so the remote's parallax moves the
clapperboard over the S.
"""

import json
import pathlib

from PIL import Image, ImageDraw, ImageFont

ROOT = pathlib.Path(__file__).resolve().parent.parent / "apple" / "App"
SOURCE = ROOT / "AppIcon.icon" / "Assets"
OUT = ROOT / "SymairaMediaTV" / "Assets.xcassets" / "App Icon & Top Shelf Image.brandassets"
INFO = {"author": "xcode", "version": 1}
# Fills of the layers in icon.json (Default appearance), back to front.
GRAPHITE = (52, 51, 47)  # the S, top.png and bot.png
LINES = (140, 138, 132, 230)  # contour lines, opacity 0.9
INDEX = (181, 162, 127)  # the champagne index line
CHAMPAGNE = (142, 122, 87)  # the clapperboard, signet.png
TOP, BOTTOM = (240, 240, 238), (230, 230, 227)  # around the icon's solid fill (236, 236, 234)
# Union of all marks on the 1024 canvas of the .icon package.
MARK = (133, 116, 857, 871)
S_LAYERS = (("top.png", GRAPHITE), ("bot.png", GRAPHITE), ("lines.png", LINES), ("index.png", INDEX))


def background(size):
    w, h = size
    im = Image.new("RGB", size)
    draw = ImageDraw.Draw(im)
    for y in range(h):
        t = y / max(h - 1, 1)
        draw.line([(0, y), (w, y)], fill=tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)))
    return im.convert("RGBA")


def tinted(name, color):
    """A white mask of the .icon package in the fill colour icon.json gives it."""
    src = Image.open(SOURCE / name).convert("RGBA")
    alpha = src.getchannel("A")
    if len(color) == 4:
        alpha = alpha.point(lambda a: a * color[3] // 255)
    return Image.merge("RGBA", (*Image.new("RGB", src.size, color[:3]).split(), alpha))


def source(name):
    """signet.png alone, or "S" for the S with its lines, composed like icon.json."""
    if name == "signet.png":
        return tinted(name, CHAMPAGNE)
    out = Image.new("RGBA", Image.open(SOURCE / "top.png").size, (0, 0, 0, 0))
    for part, color in S_LAYERS:
        out.alpha_composite(tinted(part, color))
    return out


def layer(name, size, height_share, center_x=0.5):
    """One mark on a transparent canvas, scaled so both marks together take height_share."""
    src = source(name)
    w, h = size
    scale = h * height_share / (MARK[3] - MARK[1])
    scaled = src.resize((round(src.width * scale), round(src.height * scale)), Image.Resampling.LANCZOS)
    x = round(w * center_x - (MARK[0] + MARK[2]) / 2 * scale)
    y = round(h / 2 - (MARK[1] + MARK[3]) / 2 * scale)
    canvas = Image.new("RGBA", size, (0, 0, 0, 0))
    canvas.alpha_composite(scaled, (x, y))
    return canvas


def write_json(path, data):
    path.mkdir(parents=True, exist_ok=True)
    (path / "Contents.json").write_text(json.dumps(data, indent=2) + "\n")


def imageset(path, images):
    entries = []
    for scale, im in images:
        name = f"{path.stem.replace(' ', '-')}@{scale}.png"
        path.mkdir(parents=True, exist_ok=True)
        im.save(path / name)
        entries.append({"filename": name, "idiom": "tv", "scale": scale})
    write_json(path, {"images": entries, "info": INFO})


def stack(path, base, scales):
    layers = {
        "Front": lambda s: layer("signet.png", s, 0.74),
        "Middle": lambda s: layer("S", s, 0.74),
        "Back": background,
    }
    for name, make in layers.items():
        lpath = path / f"{name}.imagestacklayer"
        write_json(lpath, {"info": INFO})
        imageset(lpath / "Content.imageset",
                 [(f"{k}x", make((base[0] * k, base[1] * k))) for k in scales])
    write_json(path, {"info": INFO, "layers": [{"filename": f"{n}.imagestacklayer"} for n in layers]})


def top_shelf(size):
    """Marks left of the middle, the name right of them; the whole row centered."""
    im = background(size)
    w, h = size
    for name in ("S", "signet.png"):
        im.alpha_composite(layer(name, size, 0.62, center_x=(w / 2 - h * 0.62) / w))
    font = ImageFont.truetype("/System/Library/Fonts/SFNS.ttf", round(h * 0.15))
    draw = ImageDraw.Draw(im)
    box = draw.textbbox((0, 0), "Symaira Media", font=font)
    draw.text((round(w / 2 - h * 0.22), round(h / 2 - (box[1] + box[3]) / 2)), "Symaira Media",
              font=font, fill=GRAPHITE)
    return im.convert("RGB")


def main():
    write_json(OUT.parent, {"info": INFO})
    stack(OUT / "App Icon.imagestack", (400, 240), (1, 2))
    stack(OUT / "App Icon - App Store.imagestack", (1280, 768), (1,))
    imageset(OUT / "Top Shelf Image.imageset", [("1x", top_shelf((1920, 720))), ("2x", top_shelf((3840, 1440)))])
    imageset(OUT / "Top Shelf Image Wide.imageset",
             [("1x", top_shelf((2320, 720))), ("2x", top_shelf((4640, 1440)))])
    write_json(OUT, {"assets": [
        {"filename": "App Icon - App Store.imagestack", "idiom": "tv", "role": "primary-app-icon", "size": "1280x768"},
        {"filename": "App Icon.imagestack", "idiom": "tv", "role": "primary-app-icon", "size": "400x240"},
        {"filename": "Top Shelf Image Wide.imageset", "idiom": "tv", "role": "top-shelf-image-wide", "size": "2320x720"},
        {"filename": "Top Shelf Image.imageset", "idiom": "tv", "role": "top-shelf-image", "size": "1920x720"},
    ], "info": INFO})


if __name__ == "__main__":
    main()
