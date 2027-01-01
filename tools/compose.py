"""Compose README previews from tools/preview renders onto a synthetic desktop.
Usage: python tools/compose.py <preview-binary> <out-dir>"""
import subprocess, sys, os, math
from PIL import Image, ImageDraw, ImageFilter
BIN, OUT = sys.argv[1], sys.argv[2]
W, H = 6000, 1720

def wallpaper():
    img = Image.new("RGB", (W // 8, H // 8))
    px = img.load()
    # calm but coloured desktop: muted teal -> dusty blue -> warm peach (saturation ~40 %),
    # with a deep blue-teal pool and a pale peach glow, so glass and Mica both have something to show
    stops = [(0.0, (84, 138, 140)), (0.5, (104, 126, 168)), (1.0, (212, 160, 130))]
    def ramp(u):
        u = min(1.0, max(0.0, u))
        for (u0, c0), (u1, c1) in zip(stops, stops[1:]):
            if u <= u1:
                k = (u - u0) / (u1 - u0)
                k = k * k * (3 - 2 * k)
                return [c0[i] + (c1[i] - c0[i]) * k for i in range(3)]
        return list(stops[-1][1])
    def mix(c, d, k): return [c[i] + (d[i] - c[i]) * k for i in range(3)]
    for y in range(img.height):
        for x in range(img.width):
            s, t = x / img.width, y / img.height
            def blob(cx, cy, r): return math.exp(-((s - cx) ** 2 * 2.6 + (t - cy) ** 2) / (r * r))
            c = ramp(0.62 * s + 0.38 * t + 0.06 * math.sin(6.0 * t + 2.0 * s))
            c = mix(c, (58, 92, 112), 0.45 * blob(.30, .80, .42))
            c = mix(c, (232, 196, 170), 0.35 * blob(.80, .18, .38))
            c = mix(c, (176, 134, 150), 0.25 * blob(.55, .55, .30))
            px[x, y] = tuple(max(0, min(255, int(v))) for v in c)
    return img.resize((W, H), Image.BICUBIC).filter(ImageFilter.GaussianBlur(28))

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
    # mini clocks in a 2 x 2 grid; the finished one has its two droplets budding off below
    for i, (m, d) in enumerate([(m1, True), (m2, False), (m3, True), (m4, False)]):
        mx, my = x + (i % 2) * (m1.width + 90), 120 + (i // 2) * (m1.height + 90)
        place(canvas, wall, m, mx, my, d, glass, raw=True)
        if i == 2:
            dr = render("dark", "drops", glass)
            canvas.alpha_composite(dr, (mx + (m.width - dr.width) // 2, my + m.height))
    x += 2 * m1.width + 90
    canvas = canvas.crop((0, 0, x + 120, H))
    canvas.convert("RGB").resize((canvas.width // 2, canvas.height // 2), Image.LANCZOS).save(f"{OUT}/preview-{name}.png", optimize=True)
    print("wrote", name)
