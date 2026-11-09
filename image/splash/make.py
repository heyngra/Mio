import sys
from PIL import Image, ImageDraw, ImageFilter, ImageFont

out, fonts, cjk = sys.argv[1], sys.argv[2], sys.argv[3]
preview = sys.argv[4] if len(sys.argv) > 4 else None
S = 2
BG = (0x0e, 0x0f, 0x14)
ACCENT = (0x8a, 0xa4, 0xff)
PINK = (0xff, 0x7a, 0xb6)
ON_ACCENT = (0x0b, 0x10, 0x20)
TEXT = (0xec, 0xee, 0xf4)
TRACK = (0x2a, 0x2e, 0x39)


def mix(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


tile = 120 * S
pad = 60 * S
size = tile + 2 * pad
logo = Image.new("RGBA", (size, size), BG + (0,))
glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
ImageDraw.Draw(glow).rounded_rectangle((pad, pad + 10 * S, pad + tile, pad + tile + 10 * S), 38 * S, fill=ACCENT + (110,))
glow = glow.filter(ImageFilter.GaussianBlur(26 * S))
logo.alpha_composite(glow)
grad = Image.new("RGBA", (tile, tile))
end = mix(ACCENT, PINK, 0.4)
for y in range(tile):
    for x in range(tile):
        grad.putpixel((x, y), mix(ACCENT, end, (x + y) / (2 * tile - 2)) + (255,))
mask = Image.new("L", (tile, tile), 0)
ImageDraw.Draw(mask).rounded_rectangle((0, 0, tile - 1, tile - 1), 38 * S, fill=255)
logo.paste(grad, (pad, pad), mask)
font = ImageFont.truetype(cjk, 46 * S)
d = ImageDraw.Draw(logo)
d.text((size / 2, size / 2), "澪", font=font, fill=ON_ACCENT, anchor="mm")
logo.save(f"{out}/logo.png")

font = ImageFont.truetype(f"{fonts}/Inter-ExtraBold.ttf", 34 * S)
box = font.getbbox("Mio")
word = Image.new("RGBA", (box[2] + 8 * S, 48 * S), (0, 0, 0, 0))
ImageDraw.Draw(word).text((word.width / 2, word.height / 2), "Mio", font=font, fill=TEXT, anchor="mm")
word.save(f"{out}/wordmark.png")

h = 6 * S
track = Image.new("RGBA", (240 * S, h), (0, 0, 0, 0))
ImageDraw.Draw(track).rounded_rectangle((0, 0, track.width - 1, h - 1), h // 2, fill=TRACK + (255,))
track.save(f"{out}/track.png")
cap = Image.new("RGBA", (h, h), (0, 0, 0, 0))
ImageDraw.Draw(cap).ellipse((0, 0, h - 1, h - 1), fill=ACCENT + (255,))
cap.crop((0, 0, h // 2, h)).save(f"{out}/fill-left.png")
cap.crop((h // 2, 0, h, h)).save(f"{out}/fill-right.png")
Image.new("RGBA", (1, h), ACCENT + (255,)).save(f"{out}/fill.png")

DIM = (0x9a, 0xa0, 0xb4)
MESSAGES = {
    "find": "Looking for the Mio stick",
    "copy": "Copying Mio to RAM",
    "retry": "Copying again",
    "stick": "Running from the stick, keep it plugged in",
    "root": "Starting the system",
    "sound": "Starting sound",
    "app": "Opening Mio",
}
font = ImageFont.truetype(f"{fonts}/Inter-SemiBold.ttf", 15 * S)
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

title_font = ImageFont.truetype(f"{fonts}/Inter-Bold.ttf", 28 * S)
body_font = ImageFont.truetype(f"{fonts}/Inter-Regular.ttf", 18 * S)
key_font = ImageFont.truetype(f"{fonts}/Inter-SemiBold.ttf", 15 * S)
key_bold = ImageFont.truetype(f"{fonts}/Inter-ExtraBold.ttf", 15 * S)
title_h = 40 * S


def title_image(path, title, body=None):
    width = title_font.getbbox(title)[2]
    height = title_h
    if body:
        width = max(width, body_font.getbbox(body)[2])
        height += (12 + 28) * S
    width += 4 * S
    img = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.text((width / 2, title_h / 2), title, font=title_font, fill=TEXT + (255,), anchor="mm")
    if body:
        draw.text((width / 2, title_h + (12 + 14) * S), body, font=body_font, fill=DIM + (255,), anchor="mm")
    img.save(path)


title_image(f"{out}/plug.png", "Plug the USB stick back in")
FATAL = {
    "damaged": "The USB stick is damaged. Flash it again.",
    "missing": "The USB stick wasn't found. Plug it in and restart.",
    "memory": "This computer doesn't have enough memory.",
}
for key, body in FATAL.items():
    title_image(f"{out}/fatal-{key}.png", "Mio can't start", body)

pill_h = 32 * S
pad = 10 * S
gap = 8 * S
spread = 24 * S
parts = [("Any key", "Restart"), ("D", "Details")]
sizes = [
    (max(key_bold.getbbox(k)[2] + 2 * pad, pill_h), key_font.getbbox(label)[2]) for k, label in parts
]
total = sum(p + gap + t for p, t in sizes) + spread * (len(parts) - 1)
img = Image.new("RGBA", (total, pill_h), (0, 0, 0, 0))
draw = ImageDraw.Draw(img)
x = 0
for (k, label), (pill, text_w) in zip(parts, sizes):
    draw.rounded_rectangle((x, 0, x + pill - 1, pill_h - 1), 8 * S, fill=(255, 255, 255, 36))
    draw.text((x + pill / 2, pill_h / 2), k, font=key_bold, fill=TEXT + (255,), anchor="mm")
    x += pill + gap
    draw.text((x, pill_h / 2), label, font=key_font, fill=DIM + (255,), anchor="lm")
    x += text_w + spread
img.save(f"{out}/keys.png")

if not preview:
    sys.exit(0)
prev = Image.new("RGBA", (1920, 1080), BG + (255,))
lg = logo.resize((size // S, size // S), Image.LANCZOS)
wm = word.resize((word.width // S, word.height // S), Image.LANCZOS)
cy = 1080 // 2 - 60
prev.alpha_composite(lg, (960 - lg.width // 2, cy - lg.height // 2))
prev.alpha_composite(wm, (960 - wm.width // 2, cy + 60 + 28))
tr = track.resize((240, 6), Image.LANCZOS)
prev.alpha_composite(tr, (960 - 120, cy + 60 + 28 + 48 + 36))
ImageDraw.Draw(prev).rounded_rectangle((840, cy + 172, 840 + 144, cy + 177), 3, fill=ACCENT + (255,))
prev.convert("RGB").save(preview)
