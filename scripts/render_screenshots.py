#!/usr/bin/env python3
"""Render README screenshots from the menu's real draw commands.

Usage: python3 scripts/render_screenshots.py [--only settings] [--assets PATH]
       python3 scripts/render_screenshots.py --offline

JSON, downloaded faces, and other temporary files stay in target/readme-screenshots.
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import urllib.request

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "docs/screenshots"
WORK = ROOT / "target/readme-screenshots"
NEAREST = Image.Resampling.NEAREST
W = 480
SCREENS = {
    "main": "main",
    "settings": "settings",
    "groups": "groups",
    "groups_create": "create-group",
    "invite": "group-invites",
    "volumes": "player-volumes",
}
FACE_SOURCES = {"Bob": "Steve"}
FACE_COMMANDS = {10: "Alice", 11: "Bob", 12: "JKearnsl", 13: "Charlie"}


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, help="prepared assets/minecraft directory")
    parser.add_argument("--only", choices=SCREENS, help="render one screen instead of all")
    parser.add_argument("--offline", action="store_true", help="use cached faces without downloading")
    return parser.parse_args()


def prepared_assets():
    manifest = (ROOT / "horizon-mod.toml").read_text()
    game = re.search(r'^game = "([^"]+)"', manifest, re.MULTILINE).group(1)
    pattern = f".local/share/horizon-launcher/versions/*/.local/horizon-client/{game}/assets/minecraft"
    candidates = sorted(
        Path.home().glob(pattern),
        key=lambda path: path.stat().st_mtime,
        reverse=True,
    )
    if not candidates:
        raise SystemExit(f"No prepared Minecraft {game} assets found; pass --assets PATH")
    return candidates[0]


def ensure_faces(offline):
    heads = WORK / "heads"
    heads.mkdir(parents=True, exist_ok=True)
    for name in ["JKearnsl", "Alice", "Bob", "Charlie"]:
        target = heads / f"{name}.png"
        if target.exists():
            continue
        if offline:
            raise SystemExit(f"Missing cached face {target}; run once without --offline")
        source = FACE_SOURCES.get(name, name)
        with urllib.request.urlopen(f"https://minotar.net/avatar/{source}/8.png", timeout=20) as response:
            target.write_bytes(response.read())


def rgba(value):
    return ((value >> 16) & 255, (value >> 8) & 255, value & 255, (value >> 24) & 255)


def fill(image, rect, value):
    x, y, w, h = (round(v) for v in rect)
    layer = Image.new("RGBA", image.size)
    ImageDraw.Draw(layer).rectangle((x, y, x + w - 1, y + h - 1), fill=rgba(value))
    image.alpha_composite(layer)


def block(image, assets, name, x, y, size=16):
    texture = Image.open(assets / f"textures/block/{name}.png").convert("RGBA")
    image.alpha_composite(texture.resize((size, size), NEAREST), (x, y))


def background(assets, canvas_height):
    image = Image.new("RGBA", (W, canvas_height))
    draw = ImageDraw.Draw(image)
    for y in range(156):
        t = y / 155
        color = (round(105 + 75 * t), round(159 + 55 * t), round(216 + 30 * t), 255)
        draw.line((0, y, W, y), fill=color)
    for x, y, w in [(28, 28, 62), (61, 20, 46), (270, 40, 72), (305, 32, 42), (412, 22, 48)]:
        draw.rectangle((x, y, x + w, y + 8), fill=(235, 241, 244, 255))
    for x in range(-16, W + 16, 16):
        stone_top = 132 + ((x // 16 * 7) % 4) * 8
        for y in range(stone_top, 156, 16):
            block(image, assets, "stone", x, y)
    for x in range(-16, W + 16, 16):
        for y in range(156, canvas_height + 16, 16):
            block(image, assets, "dirt", x, y)
        block(image, assets, "grass_block_top", x, 140)
        block(image, assets, "grass_block_top", x, 156)
    for x, y in [(64, 108), (368, 92)]:
        for ty in range(y, 140, 16):
            block(image, assets, "oak_log", x, ty)
        for dx in (-16, 0, 16):
            for dy in (-32, -16):
                block(image, assets, "oak_leaves", x + dx, y + dy)
        block(image, assets, "oak_leaves", x, y - 48)
    for x, y in [(208, 124), (224, 124), (240, 124), (224, 108), (400, 124), (416, 124)]:
        block(image, assets, "grass_block_top", x, y)
    return image


def load_font(assets):
    data = json.loads((assets / "font/include/default.json").read_text())
    font = {}
    for provider in data["providers"]:
        if provider.get("type") != "bitmap":
            continue
        path = assets / "textures" / provider["file"].split(":", 1)[1]
        sheet = Image.open(path).convert("RGBA")
        cell = sheet.width // 16
        for row, chars in enumerate(provider["chars"]):
            for column, char in enumerate(chars):
                if char == "\0":
                    continue
                glyph = sheet.crop((column * cell, row * cell, (column + 1) * cell, (row + 1) * cell))
                bounds = glyph.getchannel("A").getbbox()
                advance = 4 if char == " " else (bounds[2] + 1 if bounds else 6)
                font[char] = (glyph, provider.get("ascent", 7), advance)
    return font


def text(image, font, value, at, color, shadow=False):
    x, y = at

    def pass_text(dx, dy, rgb):
        cursor = x + dx
        for char in value:
            if char not in font:
                cursor += 6
                continue
            glyph, ascent, advance = font[char]
            glyph = glyph.resize((8, 8), NEAREST)
            ink = Image.new("RGBA", (8, 8), (*rgb, 255))
            ink.putalpha(glyph.getchannel("A"))
            image.alpha_composite(ink, (round(cursor), round(y + dy + 7 - ascent)))
            cursor += advance

    if shadow:
        pass_text(1, 1, tuple(channel // 4 for channel in color))
    pass_text(0, 0, color)


def sprite(image, assets, name, src, dst):
    if name.startswith("voice_chat:"):
        path = ROOT / "assets/voice_chat/textures" / name.split(":", 1)[1]
        path = path.with_suffix(".png")
    else:
        path = assets / "textures" / (name + ".png")
    sheet = Image.open(path).convert("RGBA")
    sx, sy, sw, sh = (round(v) for v in src)
    dx, dy, dw, dh = (round(v) for v in dst)
    part = sheet.crop((sx, sy, sx + sw, sy + sh)).resize((dw, dh), NEAREST)
    image.alpha_composite(part, (dx, dy))


def face(image, name, dst):
    head = Image.open(WORK / f"heads/{name}.png").convert("RGBA")
    head = head.resize((8, 8), NEAREST)
    dx, dy, dw, dh = (round(v) for v in dst)
    image.alpha_composite(head.resize((dw, dh), NEAREST), (dx, dy))


def hud(image, assets, font):
    fill(image, (4, 4, 118, 12), 0x90000000)
    sprite(image, assets, "voice_chat:gui/icon_group", (0, 0, 16, 16), (5, 5, 10, 10))
    text(image, font, "Group: Expedition", (18, 6), (85, 255, 85), True)
    players = [("Alice", True, False), ("Bob", False, True), ("Charlie", False, False), ("JKearnsl", False, False)]
    for index, (name, talking, muted) in enumerate(players):
        y = 18 + index * 18
        width = len(name) * 6 + 24 + (12 if muted else 0)
        fill(image, (4, y, width, 16), 0x70000000)
        face(image, name, (4, y, 16, 16))
        if not talking:
            fill(image, (4, y, 16, 16), 0x40000000)
        frame = 0xFFFFFFFF if talking else 0x70AAAAAA
        fill(image, (4, y, 16, 1), frame)
        fill(image, (4, y + 15, 16, 1), frame)
        fill(image, (4, y, 1, 16), frame)
        fill(image, (19, y, 1, 16), frame)
        text(image, font, name, (24, y + 4), (255, 255, 255) if talking else (170, 170, 170), True)
        if muted:
            x = 28 + len(name) * 6
            sprite(image, assets, "voice_chat:gui/icon_mute", (0, 0, 16, 16), (x, y + 4, 8, 8))


def main():
    args = arguments()
    assets = args.assets or prepared_assets()
    WORK.mkdir(parents=True, exist_ok=True)
    (WORK / "json").mkdir(exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    ensure_faces(args.offline)

    env = os.environ.copy()
    env["DUMP_MENU"] = str(WORK / "json")
    env["DUMP_LANG"] = "en_us"
    subprocess.run(
        ["cargo", "test", "--offline", "dump_menu_json"],
        cwd=ROOT,
        env=env,
        check=True,
    )

    font = load_font(assets)
    selected = [args.only] if args.only else SCREENS
    for source in selected:
        height = 320 if source == "settings" else 270
        image = background(assets, height)
        hud(image, assets, font)
        commands = json.loads((WORK / f"json/menu_{source}.json").read_text())
        for command in commands:
            kind = command["t"]
            if kind == "fill":
                fill(image, command["r"], command["c"])
            elif kind == "sprite":
                sprite(image, assets, command["n"], command["src"], command["dst"])
            elif kind == "face":
                name = FACE_COMMANDS.get(command["u"])
                if name:
                    face(image, name, command["dst"])
            elif kind == "text":
                color = command["c"]
                rgb = ((color >> 16) & 255, (color >> 8) & 255, color & 255)
                text(image, font, command["s"], command["p"], rgb, command["sh"])
        target = OUT / f"{SCREENS[source]}.png"
        image.resize((W * 2, height * 2), NEAREST).convert("RGB").save(target, optimize=True)
        print(target)


if __name__ == "__main__":
    main()
