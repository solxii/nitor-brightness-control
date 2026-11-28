# Generates assets/nitor.ico, assets/nitor-plus.ico and the website icons
# site/nitor.png, site/nitor-plus.png (run from assets/: python3 make_icons.py). Needs Pillow.
#
# SOLXII design language (lander/DESIGN.md): flat fills, no gradients, no shadows, palette
# colours only. A regolith-white "N" on an obsidian rounded square; the right stroke is the
# edition colour: cobalt (Nitor) or Mars red (Nitor Plus), the dark-mode variants, which are
# the ones DESIGN.md allows on obsidian. 16-24 px use thicker strokes so the letter stays crisp.
from PIL import Image, ImageDraw

OBSIDIAN = (0x0E, 0x0F, 0x13)
REGOLITH = (0xF4, 0xF1, 0xEA)
COBALT = (0x5B, 0x8D, 0xEF)  # --cobalt, dark mode
MARS = (0xE2, 0x62, 0x2F)  # --mars, dark mode
S = 1024


def make(accent, small=False):
    im = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    m = 24 if small else 40
    d.rounded_rectangle([m, m, S - m, S - m], radius=200 if small else 220, fill=OBSIDIAN)
    sw = 150 if small else 118  # stem width
    top, bot = 236, 788
    lx = 262
    rx = S - 262 - sw
    d.rectangle([rx, top, rx + sw, bot], fill=accent)  # right stem: edition colour
    d.rectangle([lx, top, lx + sw, bot], fill=REGOLITH)  # left stem
    # diagonal from the top of the left stem to the bottom of the right stem
    d.polygon([(lx, top), (lx + sw * 1.15, top), (rx + sw, bot), (rx + sw - sw * 1.15, bot)], fill=REGOLITH)
    return im


def ico(accent, path):
    big, small = make(accent), make(accent, small=True)
    imgs = [(small if n <= 24 else big).resize((n, n), Image.LANCZOS) for n in (256, 64, 48, 40, 32, 24, 20, 16)]
    imgs[0].save(path, format="ICO", sizes=[(i.width, i.height) for i in imgs], append_images=imgs[1:])
    return big


for accent, name in ((COBALT, "nitor"), (MARS, "nitor-plus")):
    big = ico(accent, f"{name}.ico")
    big.resize((256, 256), Image.LANCZOS).save(f"../site/{name}.png", optimize=True)
