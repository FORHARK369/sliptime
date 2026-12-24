"""Compose README previews from tools/preview renders onto a synthetic desktop.
Usage: python tools/compose.py <preview-binary> <out-dir>"""
import subprocess, sys, os, math
from PIL import Image, ImageDraw, ImageFilter
BIN, OUT = sys.argv[1], sys.argv[2]
W, H = 4500, 1560

def wallpaper():
    img = Image.new("RGB", (W // 8, H // 8))
    px = img.load()
    for y in range(img.height):
        for x in range(img.width):
            s, t = x / img.width, y / img.height
            def blob(cx, cy, r): return math.exp(-((s - cx) ** 2 + (t - cy) ** 2) / (r * r))
            # calm, pale desktop: soft gray-blue drifting into warm beige, low saturation
            b1, b2, b3 = blob(.15, .2, .45), blob(.85, .85, .5), blob(.6, .15, .35)
            base = (214 + 10 * t, 220 + 4 * t, 228 - 8 * t)
            r = base[0] - 10 * b1 + 14 * b2 + 4 * b3
            g = base[1] - 4 * b1 + 8 * b2 + 4 * b3
            b = base[2] + 6 * b1 - 10 * b2 + 2 * b3
            px[x, y] = (min(255, int(r)), min(255, int(g)), min(255, int(b)))
    return img.resize((W, H), Image.BICUBIC).filter(ImageFilter.GaussianBlur(20))

def render(dark, scene, glass):
    path = f"/tmp/cmp-{dark}-{scene}-{glass}.png"
    subprocess.run([BIN, dark, scene, path, "glass" if glass else "std"], check=True)
    return Image.open(path).convert("RGBA")

def place(canvas, wall, win, x, y, dark, glass, radius=16, raw=False):
    w, h = win.size
    region = wall.crop((x, y, x + w, y + h))
    if raw:  # mini clock paints its own translucent background over the bare desktop
        back = region.copy()
    elif glass:
        back = region.filter(ImageFilter.GaussianBlur(36))
        tint = (32, 32, 38) if dark else (243, 243, 246)
        back = Image.blend(back, Image.new("RGB", back.size, tint), 0.74 if dark else 0.55)
    else:  # Mica: wallpaper colour barely showing through
        back = region.resize((max(1, w // 40), max(1, h // 40))).resize((w, h), Image.BICUBIC)
        tint = (32, 32, 32) if dark else (243, 243, 243)
        back = Image.blend(back, Image.new("RGB", back.size, tint), 0.86)
    back = back.convert("RGBA")
    back.alpha_composite(win)
    mask = Image.new("L", (w, h), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, w - 1, h - 1], radius, fill=255)
    # shadow
    sh = Image.new("RGBA", (w + 120, h + 120), (0, 0, 0, 0))
    ImageDraw.Draw(sh).rounded_rectangle([60, 70, 60 + w, 70 + h], radius, fill=(0, 0, 0, 0 if raw else 60))
    sh = sh.filter(ImageFilter.GaussianBlur(24))
    canvas.alpha_composite(sh, (x - 60, y - 60))
    if raw:  # draws its own edge and shadow
        canvas.paste(back, (x, y))
        return
    canvas.paste(back, (x, y), mask)
    ImageDraw.Draw(canvas).rounded_rectangle([x, y, x + w - 1, y + h - 1], radius,
        outline=(255, 255, 255, 40) if dark else (0, 0, 0, 40), width=2)

wall = wallpaper()
os.makedirs(OUT, exist_ok=True)
for glass, name in [(False, "standard"), (True, "glass")]:
    canvas = wall.convert("RGBA")
    shots = [("dark", "idle"), ("dark", "focus"), ("dark", "rest"), ("light", "sleep")]
    x = 120
    for d, s in shots:
        win = render(d, s, glass)
        place(canvas, wall, win, x, 120, d == "dark", glass)
        x += win.width + 110
    m1 = render("dark", "mini-run", glass)
    m2 = render("light", "mini", glass)
    m3 = render("dark", "mini-done", glass)
    m4 = render("light", "mini-faint", glass)
    for i, (m, d) in enumerate([(m1, True), (m2, False), (m3, True), (m4, False)]):
        place(canvas, wall, m, x, 240 + i * (m1.height + 110), d, glass, raw=True)
        if i == 2:  # finished: the two droplets budding off below it
            dr = render("dark", "drops", glass)
            canvas.alpha_composite(dr, (x + (m.width - dr.width) // 2, 240 + i * (m1.height + 110) + m.height))
    canvas = canvas.crop((0, 0, x + m1.width + 120, H))
    canvas.convert("RGB").resize((canvas.width // 2, canvas.height // 2), Image.LANCZOS).save(f"{OUT}/preview-{name}.png", optimize=True)
    print("wrote", name)
