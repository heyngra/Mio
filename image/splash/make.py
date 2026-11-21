import sys
from PIL import Image, ImageDraw, ImageFont

out, fonts, cjk = sys.argv[1], sys.argv[2], sys.argv[3]
preview = sys.argv[4] if len(sys.argv) > 4 else None
S = 2
SURFACE = (0x1f, 0x22, 0x2b)
LOGO_TEXT = (0xec, 0xee, 0xf4)
ACCENT = (0x5e, 0xc4, 0xcf)
TEXT = (0xe8, 0xe9, 0xf0)
DIM = (0x9a, 0x9c, 0xb0)

tile = 120 * S
logo = Image.new("RGBA", (tile, tile), (0, 0, 0, 0))
d = ImageDraw.Draw(logo)
d.rounded_rectangle((0, 0, tile - 1, tile - 1), round(tile * 0.3), fill=SURFACE + (255,))
d.text((tile / 2, tile / 2), "澪", font=ImageFont.truetype(cjk, round(tile * 0.38)), fill=LOGO_TEXT, anchor="mm")
logo.save(f"{out}/logo.png")

h = 4 * S
track = Image.new("RGBA", (220 * S, h), (0, 0, 0, 0))
ImageDraw.Draw(track).rounded_rectangle((0, 0, track.width - 1, h - 1), h // 2, fill=(255, 255, 255, 0x1f))
track.save(f"{out}/track.png")
for name, colour in (("fill", ACCENT + (255,)), ("paused", (255, 255, 255, 0x59))):
    cap = Image.new("RGBA", (h, h), (0, 0, 0, 0))
    ImageDraw.Draw(cap).ellipse((0, 0, h - 1, h - 1), fill=colour)
    cap.crop((0, 0, h // 2, h)).save(f"{out}/{name}-left.png")
    cap.crop((h // 2, 0, h, h)).save(f"{out}/{name}-right.png")
    Image.new("RGBA", (1, h), colour).save(f"{out}/{name}.png")

MESSAGES = {
    "find": "Looking for the Mio stick",
    "copy": "Copying Mio to RAM",
    "retry": "Copying again",
    "stick": "Running from the stick, keep it plugged in",
    "root": "Starting the system",
    "sound": "Starting sound",
    "app": "Opening Mio",
    "check": "Checking the stick",
    "finish": "Finishing the update",
    "room": "Making room for saved data",
}
font = ImageFont.truetype(f"{fonts}/Inter-SemiBold.ttf", 16 * S)
line_h = 22 * S
for key, text in MESSAGES.items():
    box = font.getbbox(text)
    img = Image.new("RGBA", (box[2] + 2 * S, line_h), (0, 0, 0, 0))
    ImageDraw.Draw(img).text((0, line_h / 2), text, font=font, fill=DIM + (255,), anchor="lm")
    img.save(f"{out}/msg-{key}.png")
cell = max(font.getbbox(str(n))[2] for n in range(10))
for n in range(10):
    img = Image.new("RGBA", (cell, line_h), (0, 0, 0, 0))
    ImageDraw.Draw(img).text((cell / 2, line_h / 2), str(n), font=font, fill=TEXT + (255,), anchor="mm")
    img.save(f"{out}/digit-{n}.png")
box = font.getbbox("%")
img = Image.new("RGBA", (box[2] + S, line_h), (0, 0, 0, 0))
ImageDraw.Draw(img).text((0, line_h / 2), "%", font=font, fill=TEXT + (255,), anchor="lm")
img.save(f"{out}/percent.png")

title_font = ImageFont.truetype(f"{fonts}/Inter-Bold.ttf", 24 * S)
body_font = ImageFont.truetype(f"{fonts}/Inter-Regular.ttf", 20 * S)
key_font = ImageFont.truetype(f"{fonts}/Inter-SemiBold.ttf", 16 * S)
key_bold = ImageFont.truetype(f"{fonts}/Inter-Bold.ttf", 16 * S)
title_h = 32 * S
body_gap = 12 * S
body_h = 26 * S


def title_image(path, title, body=None):
    width = title_font.getbbox(title)[2]
    height = title_h
    if body:
        width = max(width, body_font.getbbox(body)[2])
        height += body_gap + body_h
    width += 4 * S
    img = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.text((width / 2, title_h / 2), title, font=title_font, fill=TEXT + (255,), anchor="mm")
    if body:
        draw.text((width / 2, title_h + body_gap + body_h / 2), body, font=body_font, fill=DIM + (255,), anchor="mm")
    img.save(path)
    return img


plug = title_image(f"{out}/plug.png", "Plug the USB stick back in")
FATAL = {
    "damaged": "The USB stick is damaged. Flash it again.",
    "missing": "The USB stick wasn't found. Plug it in and restart.",
    "twin": "Another Mio stick is plugged in. Unplug it and restart.",
    "memory": "This computer doesn't have enough memory.",
    "failed": "Something went wrong while starting.",
}
fatal = None
for key, body in FATAL.items():
    img = title_image(f"{out}/fatal-{key}.png", "Mio can't start", body)
    fatal = fatal or img

pill_h = 32 * S
pad = 10 * S
gap = 8 * S
spread = 24 * S


def keys_image(path, parts):
    sizes = [
        (max(key_bold.getbbox(k)[2] + 2 * pad, pill_h), key_font.getbbox(label)[2]) for k, label in parts
    ]
    total = sum(p + gap + t for p, t in sizes) + spread * (len(parts) - 1)
    img = Image.new("RGBA", (total, pill_h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    x = 0
    for (k, label), (pill, text_w) in zip(parts, sizes):
        draw.rounded_rectangle((x, 0, x + pill - 1, pill_h - 1), 8 * S, fill=(255, 255, 255, 0x1a))
        draw.text((x + pill / 2, pill_h / 2), k, font=key_bold, fill=TEXT + (255,), anchor="mm")
        x += pill + gap
        draw.text((x, pill_h / 2), label, font=key_font, fill=DIM + (255,), anchor="lm")
        x += text_w + spread
    img.save(path)
    return img


keys = keys_image(f"{out}/keys.png", [("Any key", "Restart"), ("D", "Details")])
developer = title_image(f"{out}/dev.png", "Turn on developer mode?", "Pair code")
dev_keys = keys_image(f"{out}/dev-keys.png", [("Y", "Turn on"), ("Any key", "Keep off")])
code_h = 40 * S
code_font = ImageFont.truetype(f"{fonts}/Inter-Bold.ttf", 32 * S)
code_cell = max(code_font.getbbox(str(n))[2] for n in range(10)) + 2 * S
for n in range(10):
    img = Image.new("RGBA", (code_cell, code_h), (0, 0, 0, 0))
    ImageDraw.Draw(img).text((code_cell / 2, code_h / 2), str(n), font=code_font, fill=ACCENT + (255,), anchor="mm")
    img.save(f"{out}/code-{n}.png")

if not preview:
    sys.exit(0)


def half(img):
    return img.resize((img.width // S, img.height // S), Image.LANCZOS)


def bar(frame, top, colour):
    for right, fill in ((1069, (255, 255, 255, 0x1f)), (850 + 136, colour)):
        layer = Image.new("RGBA", frame.size, (0, 0, 0, 0))
        ImageDraw.Draw(layer).rounded_rectangle((850, top, right, top + 3), 2, fill=fill)
        frame.alpha_composite(layer)


frames = []
splash = Image.new("RGBA", (1920, 1080), (0, 0, 0, 255))
splash.alpha_composite(half(logo), (900, 540 - 90))
bar(splash, 540 + 86, ACCENT + (255,))
frames.append(splash)
small = logo.resize((72, 72), Image.LANCZOS)
unplugged = Image.new("RGBA", (1920, 1080), (0, 0, 0, 255))
unplugged.alpha_composite(small, (924, 540 - 106))
unplugged.alpha_composite(half(plug), (960 - plug.width // (2 * S), 540 - 106 + 120))
bar(unplugged, 540 + 102, (255, 255, 255, 0x59))
frames.append(unplugged)
error = Image.new("RGBA", (1920, 1080), (0, 0, 0, 255))
error.alpha_composite(small, (924, 540 - 139))
error.alpha_composite(half(fatal), (960 - fatal.width // (2 * S), 540 - 139 + 120))
error.alpha_composite(half(keys), (960 - keys.width // (2 * S), 540 + 107))
frames.append(error)
sheet = Image.new("RGB", (1920, 1080 * len(frames)))
for i, frame in enumerate(frames):
    sheet.paste(frame.convert("RGB"), (0, 1080 * i))
sheet.save(preview)
