"""Build every TenancyPro logo file (SVG, PNG, ICO) from one description of the mark.

  python build.py --font "InstrumentSans[wdth,wght].ttf" [--out DIR]

Python packages: fonttools, uharfbuzz, pillow. PNG files are drawn by raster.cjs, which needs Node and
playwright-core (put its node_modules folder in NODE_PATH, and a browser in CHROME_PATH if Playwright has
none installed). The font is Instrument Sans (SIL Open Font License 1.1); it is not part of this repo.
Without --out the files are written to assets/. The website takes its favicons from assets/brand-kit/favicon/.
README.md, preview.html and site.webmanifest are written by hand.
"""
import argparse, io, json, math, shutil, subprocess, tempfile
from pathlib import Path

import uharfbuzz as hb
from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer
from PIL import Image

HERE = Path(__file__).resolve().parent
LIGHT = dict(ink="#2B1A14", acc="#C2410C", sub="#6B5248", bg="#FFFFFF", line="#E4D6CE")
DARK = dict(ink="#F5EDE8", acc="#F97342", sub="#C9B6AB", bg="#1A100C", line="#432E25")
BLACK = dict(ink="#000000", acc="#000000", sub="#000000")
WHITE = dict(ink="#FFFFFF", acc="#FFFFFF", sub="#FFFFFF")


def n(v):
    r = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if r in ("-0", "") else r


# ---- The mark: a gear ring as one path, and a database as a lid and separate disks.
def gear(c, r_tip, r_root, r_hole, teeth, width, corner):
    """Teeth and ring as one outline around (c, c), with the hole cut out by winding direction."""
    half, d = width / 2, []
    lift = math.asin(half / r_root)
    for k in range(teeth):
        a = 2 * math.pi * k / teeth
        # Tooth space: u along the tooth, v across it.
        at = lambda u, v: f"{n(c + u * math.sin(a) + v * math.cos(a))} {n(c - u * math.cos(a) + v * math.sin(a))}"
        root = r_root * math.cos(lift)
        d.append(("M" if k == 0 else f"A{n(r_root)} {n(r_root)} 0 0 1 ") + at(root, -half))
        d.append(f"L{at(r_tip - corner, -half)}A{n(corner)} {n(corner)} 0 0 1 {at(r_tip, -half + corner)}")
        d.append(f"L{at(r_tip, half - corner)}A{n(corner)} {n(corner)} 0 0 1 {at(r_tip - corner, half)}L{at(root, half)}")
    d.append(f"A{n(r_root)} {n(r_root)} 0 0 1 {n(c - r_root * math.sin(lift))} {n(c - r_root * math.cos(lift))}Z")
    h = n(r_hole)
    d.append(f"M{n(c - r_hole)} {n(c)}a{h} {h} 0 1 0 {n(2 * r_hole)} 0a{h} {h} 0 1 0 {n(-2 * r_hole)} 0Z")
    return "".join(d)


def database(c, width, ry, gap, disk, disks):
    """Lid and disks, centred on (c, c). Every gap is `gap` and every disk is `disk` high."""
    rx = width / 2
    y = c - (2 * ry + disks * (gap + disk)) / 2 + ry
    x0, x1 = n(c - rx), n(c + rx)
    parts = [f"M{x0} {n(y)}A{n(rx)} {n(ry)} 0 0 1 {x1} {n(y)}A{n(rx)} {n(ry)} 0 0 1 {x0} {n(y)}Z"]
    for _ in range(disks):
        y += gap
        parts.append(f"M{x0} {n(y)}A{n(rx)} {n(ry)} 0 0 0 {x1} {n(y)}V{n(y + disk)}A{n(rx)} {n(ry)} 0 0 1 {x0} {n(y + disk)}Z")
        y += disk
    return parts


# Master drawing on a 128 grid: centre, gear, database, index of the active disk (0 is the lid).
MASTER = dict(c=64, gear=(62, 52, 42, 16, 12, 3), db=(48, 8, 6, 8, 3), active=2)
# Pixel-grid drawings: whole-pixel edges, thicker teeth, fewer of them (and fewer disks) at 32 and 16.
SMALL = {
    64: dict(c=32, gear=(32, 26.5, 21.5, 16, 6, 1.5), db=(26, 4, 3, 5, 3), active=2),
    48: dict(c=24, gear=(24, 19.5, 15.5, 12, 6, 1.2), db=(18, 3, 2, 4, 3), active=2),
    32: dict(c=16, gear=(16, 12.6, 10, 10, 4, 0.8), db=(12, 2, 1, 3, 2), active=1),
    16: dict(c=8, gear=(8, 6.2, 5, 8, 3, 0.4), db=(6, 1, 0, 2, 2), active=1),
}


def scaled(m, size, c):
    """The master drawing at another size, centred on c."""
    k = size / 128
    t, r, h, teeth, w, q = m["gear"]
    dw, ry, g, d, count = m["db"]
    return dict(c=c, gear=(t * k, r * k, h * k, teeth, w * k, q * k), db=(dw * k, ry * k, g * k, d * k, count), active=m["active"])


def mark(col, m, dx=0.0, dy=0.0, cls=False):
    ring = gear(m["c"], *m["gear"])
    parts = database(m["c"], *m["db"])
    active = parts.pop(m["active"])
    ink = "".join(parts)
    if col["ink"] == col["acc"]:
        body = f'<path fill="{col["ink"]}" d="{ring}{ink}{active}"/>'
    elif cls:
        body = f'<path class="a" d="{ring}{active}"/><path class="i" d="{ink}"/>'
    else:
        body = f'<path fill="{col["acc"]}" d="{ring}{active}"/><path fill="{col["ink"]}" d="{ink}"/>'
    return f'<g transform="translate({n(dx)} {n(dy)})">{body}</g>' if dx or dy else body


# ---- Type, shaped with kerning and turned into outlines.
class Type:
    def __init__(self, path):
        self.path, self.cache = path, {}

    def font(self, weight):
        if weight not in self.cache:
            f = instancer.instantiateVariableFont(TTFont(self.path), {"wght": weight, "wdth": 100})
            b = io.BytesIO()
            f.save(b)
            self.cache[weight] = (f, hb.Font(hb.Face(b.getvalue())), f.getGlyphSet())
        return self.cache[weight]

    def cap(self, size):
        f = self.font(600)[0]
        return size * f["OS/2"].sCapHeight / f["head"].unitsPerEm

    def run(self, s, size, weight, x, y, track=0.0):
        """Path data with the ink starting exactly at x, and the right edge of the ink."""
        f, shaper, glyphs = self.font(weight)
        em = f["head"].unitsPerEm
        k = size / em
        buf = hb.Buffer()
        buf.add_str(s)
        buf.guess_segment_properties()
        hb.shape(shaper, buf, {"kern": True, "liga": False})
        order, pen, box = f.getGlyphOrder(), SVGPathPen(glyphs, ntos=n), BoundsPen(glyphs)
        adv, first = 0, None
        for info, pos in zip(buf.glyph_infos, buf.glyph_positions):
            g = glyphs[order[info.codepoint]]
            if first is None:
                b = BoundsPen(glyphs)
                g.draw(b)
                first = b.bounds[0]
            t = (k, 0, 0, -k, x + (adv - first + pos.x_offset) * k, y)
            g.draw(TransformPen(pen, t))
            g.draw(TransformPen(box, t))
            adv += pos.x_advance + track * em
        return pen.getCommands(), box.bounds[2]


def svg(w, h, body, title, desc="", vb=None):
    ids = "title desc" if desc else "title"
    d = f'<desc id="desc">{desc}</desc>' if desc else ""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="{vb or f"0 0 {w} {h}"}" role="img" '
            f'aria-labelledby="{ids}"><title id="title">{title}</title>{d}{body}</svg>\n')


T_MARK, T_LOGO = "TenancyPro mark", "TenancyPro for Laravel Rust"
D_MARK = "A gear around a database made of a lid and separate disks, the middle disk highlighted."
FAMILY = "font-family=\"'Instrument Sans', Inter, 'Segoe UI', Helvetica, Arial, sans-serif\""


def lockup(ty, c, live=False):
    """Mark, wordmark and second line on 560 x 140."""
    d, space, size, track = 112, 22, 73, -0.022
    x = (560 - d - space - ty.run("TenancyPro", size, 600, 0, 0, track)[1]) / 2
    tx, top, bottom = x + d + space, 24, 116
    out = mark(c, scaled(MASTER, d * 128 / 124, 70), x + d / 2 - 70)
    b1 = top + ty.cap(size)
    if live:
        return (out + f'<text x="{n(tx - 2)}" y="{n(b1)}" {FAMILY} font-size="{size}" font-weight="600" letter-spacing="-1.6" fill="{c["ink"]}">TenancyPro</text>'
                f'<text x="{n(tx - 1)}" y="{bottom}" {FAMILY} font-size="25" font-weight="500" fill="{c["sub"]}">for Laravel Rust</text>')
    return (out + f'<path fill="{c["ink"]}" d="{ty.run("TenancyPro", size, 600, tx, b1, track)[0]}"/>'
            f'<path fill="{c["sub"]}" d="{ty.run("for Laravel Rust", 25, 500, tx, bottom)[0]}"/>')


def banner(ty):
    c, x = DARK, 80
    line = lambda s, size, y: ty.run(s, size, 500, x, y)[0]
    body = (f'<rect width="1200" height="400" fill="{c["bg"]}"/>'
            + mark(c, scaled(MASTER, 304 * 128 / 124, 200), 768)
            + f'<path fill="{c["ink"]}" d="{ty.run("TenancyPro", 116, 600, x, 168, -0.024)[0]}{line("Database-per-tenant multitenancy", 32, 236)}{line("for Laravel Rust", 32, 277)}"/>'
            + f'<path fill="{c["sub"]}" d="{line("One application. Many businesses. No shared data.", 23, 326)}"/>')
    return svg(1200, 400, body, "TenancyPro: database-per-tenant multitenancy for Laravel Rust", D_MARK)


def build(ty, out):
    files, jobs = {}, []
    inset = lambda b: f'<g transform="translate(42 10.5) scale(.85)">{b}</g>'
    card = lambda c: f'<rect x=".5" y=".5" width="559" height="139" rx="20" fill="{c["bg"]}" stroke="{c["line"]}"/>'
    tile = lambda c, z: f'<rect x=".5" y=".5" width="{z - 1}" height="{z - 1}" rx="{n(z * .22)}" fill="{c["bg"]}" stroke="{c["line"]}"/>'
    clear, tiled = scaled(MASTER, 96, 48), scaled(MASTER, 78, 48)
    kit = "brand-kit/svg/"
    for name, c in (("light", LIGHT), ("dark", DARK)):
        files[f"{kit}icons/icon-{name}-transparent.svg"] = svg(96, 96, mark(c, clear), T_MARK, D_MARK)
        files[f"{kit}icons/icon-{name}-background.svg"] = svg(96, 96, tile(c, 96) + mark(c, tiled), T_MARK, D_MARK)
        for live, folder, end in ((False, "logos", ""), (True, "editable", "-editable")):
            files[f"{kit}{folder}/logo-{name}-transparent{end}.svg"] = svg(560, 140, lockup(ty, c, live), T_LOGO)
            files[f"{kit}{folder}/logo-{name}-background{end}.svg"] = svg(560, 140, card(c) + inset(lockup(ty, c, live)), T_LOGO)
        for kind in ("icons/icon", "logos/logo"):
            files[f"brand/{kind.split('/')[1]}-{name}-transparent.svg"] = files[f"{kit}{kind}-{name}-transparent.svg"]
        files["logo.svg" if name == "dark" else "logo-light.svg"] = svg(480, 120, card(c) + inset(lockup(ty, c)), T_LOGO, vb="0 0 560 140")
        for z in (16, 32, 48, 64, 128, 192, 256, 512, 1024):
            a, b = files[f"{kit}icons/icon-{name}-transparent.svg"], files[f"{kit}icons/icon-{name}-background.svg"]
            if z in SMALL:
                a = svg(z, z, mark(c, SMALL[z]), T_MARK)
                back = tile(c, z) + mark(c, TILE[z]) if z in TILE else f'<circle cx="8" cy="8" r="5.6" fill="{c["bg"]}"/>' + mark(c, SMALL[z])
                b = svg(z, z, back, T_MARK)
            jobs += [[a, z, z, f"brand-kit/png/icons/icon-{name}-transparent-{z}.png"], [b, z, z, f"brand-kit/png/icons/icon-{name}-background-{z}.png"]]
        for w in (560, 1120, 2240):
            for kind in ("transparent", "background"):
                jobs.append([files[f"{kit}logos/logo-{name}-{kind}.svg"], w, w // 4, f"brand-kit/png/logos/logo-{name}-{kind}-{w}w.png"])
    for name, c in (("black", BLACK), ("white", WHITE)):
        files[f"{kit}monochrome/icon-{name}.svg"] = svg(96, 96, mark(c, clear), T_MARK, D_MARK)
        files[f"{kit}monochrome/logo-{name}.svg"] = svg(560, 140, lockup(ty, c), T_LOGO)
    files["mark.svg"] = files[f"{kit}icons/icon-dark-background.svg"]
    files["banner.svg"] = banner(ty)
    style = "<style>.i{fill:%s}.a{fill:%s}@media(prefers-color-scheme:dark){.i{fill:%s}.a{fill:%s}}</style>" % (LIGHT["ink"], LIGHT["acc"], DARK["ink"], DARK["acc"])
    files["brand-kit/favicon/favicon.svg"] = svg(96, 96, style + mark(LIGHT, SMALL[32], cls=True), "TenancyPro", vb="0 0 32 32")
    # iOS rounds the corners itself, so this one is a full square.
    jobs.append([svg(96, 96, f'<rect width="96" height="96" fill="{DARK["bg"]}"/>' + mark(DARK, tiled), T_MARK), 180, 180, "brand-kit/favicon/apple-touch-icon.png"])

    for name, text in files.items():
        p = out / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8", newline="\n")
    with tempfile.TemporaryDirectory() as tmp:
        j = Path(tmp) / "jobs.json"
        j.write_text(json.dumps(jobs), encoding="utf-8")
        subprocess.run(["node", str(HERE / "raster.cjs"), str(j), str(out)], check=True)
    for _, w, h, name in jobs:
        im = Image.open(out / name)
        assert im.size == (w, h), name
        im.save(out / name, optimize=True)

    fav, icon = out / "brand-kit/favicon", lambda z: out / f"brand-kit/png/icons/icon-dark-background-{z}.png"
    for z in (16, 32, 48):
        shutil.copyfile(icon(z), fav / f"favicon-{z}.png")
    for z in (192, 512):
        shutil.copyfile(icon(z), fav / f"android-chrome-{z}.png")
    ims = [Image.open(icon(z)).convert("RGBA") for z in (16, 32, 48, 64)]
    ims[-1].save(fav / "favicon.ico", sizes=[i.size for i in ims], append_images=ims[:-1])
    shutil.copyfile(out / "brand-kit/png/logos/logo-dark-transparent-560w.png", out / "brand/logo-dark-transparent-560w.png")


# The same drawings a little smaller, for the tiles. At 16 px a tile would swallow the teeth, so only the
# inside of the gear is filled there.
TILE = {
    64: dict(c=32, gear=(27, 22.5, 18, 16, 5, 1.2), db=(22, 3, 3, 4, 3), active=2),
    48: dict(c=24, gear=(21, 17, 13.5, 12, 5, 1), db=(16, 3, 2, 3, 3), active=2),
    32: dict(c=16, gear=(14, 11, 8.8, 10, 4, 0.6), db=(10, 2, 1, 2, 2), active=1),
}

if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--font", required=True, type=Path)
    ap.add_argument("--out", type=Path)
    args = ap.parse_args()
    assets = HERE.parent.parent
    build(Type(args.font), args.out.resolve() if args.out else assets)
