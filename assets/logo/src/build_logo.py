"""Genera los masters SVG del logo de Grant (concepto «Cerraduras alineadas»).

Toda la geometría son contornos rellenos (sin trazos ni <text>).
Uso: python3 assets/logo/src/build_logo.py   (escribe en assets/logo/)
"""
import math
import os

OUT = os.path.normpath(os.path.join(os.path.dirname(__file__), ".."))

INK = "#14161B"        # Tinta
GREEN = "#0F8F5C"      # Verde concedido
GREEN_LIGHT = "#3DDC97"  # Verde concedido sobre fondo oscuro
WHITE = "#FFFFFF"


def f(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s == "-0" else s


def pt(cx, cy, r, deg):
    a = math.radians(deg)
    return cx + r * math.cos(a), cy + r * math.sin(a)


def svg(body, w, h, title="Grant"):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {f(w)} {f(h)}" '
            f'width="{f(w)}" height="{f(h)}" role="img" aria-label="{title}">\n'
            f'<title>{title}</title>\n{body}\n</svg>\n')


# ---------------------------------------------------------------- symbol
# Canvas 256. Grid unit u = 2. Anillos y ranura comparten un solo eje horizontal.
SYM = dict(rings=[(118, 92), (74, 48)], slot=17, core=27)
SMALL = dict(rings=[(118, 80)], slot=22, core=34)   # corte para <= 24 px


def slotted_ring(cx, cy, ro, ri, h):
    xo = cx + math.sqrt(ro * ro - h * h)
    xi = cx + math.sqrt(ri * ri - h * h)
    return (f"M{f(xo)} {f(cy - h)} A{ro} {ro} 0 1 0 {f(xo)} {f(cy + h)} "
            f"L{f(xi)} {f(cy + h)} A{ri} {ri} 0 1 1 {f(xi)} {f(cy - h)} Z")


def symbol_parts(spec, thin=0.0, cx=128, cy=128):
    """thin: unidades a restar de cada lado (versión invertida, compensa la irradiación)."""
    rings = " ".join(slotted_ring(cx, cy, ro - thin, ri + thin, spec["slot"] + thin)
                     for ro, ri in spec["rings"])
    c = spec["core"] - thin
    core = f"M{f(cx - c)} {f(cy - c)} H{f(cx + c)} V{f(cy + c)} H{f(cx - c)} Z"
    return rings, core


def symbol_body(spec, ring_fill, core_fill, thin=0.0):
    rings, core = symbol_parts(spec, thin)
    return (f'<path fill="{ring_fill}" d="{rings}"/>\n'
            f'<path fill="{core_fill}" d="{core}"/>')


# ---------------------------------------------------------------- wordmark
# Geométrica monolínea construida: trazo 22, altura x 100, radio de eje 39.
SW, TOP, BASE = 22, 78, 178
CY = (TOP + BASE) / 2
R = (BASE - TOP) / 2 - SW / 2
RO, RI = R + SW / 2, R - SW / 2


def rect(x0, y0, x1, y1):
    return f"M{f(x0)} {f(y0)} H{f(x1)} V{f(y1)} H{f(x0)} Z"


def annulus(cx, cy):
    return (f"M{f(cx + RO)} {f(cy)} A{f(RO)} {f(RO)} 0 1 0 {f(cx - RO)} {f(cy)} "
            f"A{f(RO)} {f(RO)} 0 1 0 {f(cx + RO)} {f(cy)} Z "
            f"M{f(cx + RI)} {f(cy)} A{f(RI)} {f(RI)} 0 1 1 {f(cx - RI)} {f(cy)} "
            f"A{f(RI)} {f(RI)} 0 1 1 {f(cx + RI)} {f(cy)} Z")


def arc_band(cx, cy, ro, ri, a0, a1):
    """Banda de anillo de a0 a a1 grados en sentido horario de pantalla (ángulo creciente)."""
    o0, o1 = pt(cx, cy, ro, a0), pt(cx, cy, ro, a1)
    i0, i1 = pt(cx, cy, ri, a0), pt(cx, cy, ri, a1)
    large = 1 if (a1 - a0) % 360 > 180 else 0
    return (f"M{f(o0[0])} {f(o0[1])} A{f(ro)} {f(ro)} 0 {large} 1 {f(o1[0])} {f(o1[1])} "
            f"L{f(i1[0])} {f(i1[1])} A{f(ri)} {f(ri)} 0 {large} 0 {f(i0[0])} {f(i0[1])} Z")


def wordmark_paths(x0):
    p = []
    h = SW / 2
    # g
    cx = x0 + RO
    p.append(annulus(cx, CY))
    sx = cx + R
    p.append(rect(sx - h, TOP, sx + h, 200.5))  # 0,5 de solape evita costuras
    p.append(arc_band(cx, 200, RO, RI, 0, 150))
    x = sx + h + 30
    # r
    sx = x + h
    p.append(rect(sx - h, TOP, sx + h, BASE))
    p.append(arc_band(sx + R, CY, RO, RI, 180, 270))
    p.append(rect(sx + R - 0.5, TOP, sx + R + 10, TOP + SW))
    x = sx + R + 10 + 22
    # a
    cx = x + RO
    p.append(annulus(cx, CY))
    sx = cx + R
    p.append(rect(sx - h, TOP, sx + h, BASE))
    x = sx + h + 30
    # n
    sx = x + h
    p.append(rect(sx - h, TOP, sx + h, BASE))
    p.append(arc_band(sx + R, CY, RO, RI, 180, 360))
    p.append(rect(sx + 2 * R - h, CY - 0.5, sx + 2 * R + h, BASE))
    x = sx + 2 * R + h + 30
    # t
    sx = x + h + 14
    p.append(rect(sx - h, 46, sx + h, BASE - 28 - h + 0.5))
    p.append(arc_band(sx + 28, BASE - 28 - h, 28 + h, 28 - h, 90, 180))
    p.append(rect(sx + 27.5, BASE - SW, sx + 40, BASE))
    p.append(rect(sx - 24, TOP, sx + 40, TOP + SW))
    return p, sx + 40


def wordmark_body(fill, x0):
    # Cada pieza es su propio <path>: así los solapes se suman y no se anulan.
    parts, end = wordmark_paths(x0)
    inner = "\n  ".join(f'<path d="{d}"/>' for d in parts)
    return f'<g fill="{fill}">\n  {inner}\n</g>', end


# ---------------------------------------------------------------- lockups
LOCK_SCALE = 0.75          # símbolo 192 px de alto en lienzo de 256
GAP = 60                   # separación símbolo–palabra ≈ 1,5 × núcleo escalado


def horizontal(ring, core, word, thin=0.0):
    sym = symbol_body(SYM, ring, core, thin)
    pad = 32
    size = 256 * LOCK_SCALE
    wx = pad + size + GAP
    wm, end = wordmark_body(word, wx)
    W = end + pad
    body = (f'<g transform="translate({pad} {(256 - size) / 2}) scale({LOCK_SCALE})">\n{sym}\n</g>\n{wm}')
    return svg(body, W, 256)


def stacked(ring, core, word, thin=0.0):
    sym = symbol_body(SYM, ring, core, thin)
    _, wend = wordmark_paths(0)
    ww = wend - (-0)  # ancho de la palabra empezando en 0
    pad = 32
    W = ww + 2 * pad
    sym_size = 220
    sx = (W - sym_size) / 2
    body = (f'<g transform="translate({f(sx)} {pad}) scale({f(sym_size / 256)})">\n{sym}\n</g>\n'
            f'<g transform="translate({f(pad)} {pad + sym_size - 10})">{wordmark_body(word, 0)[0]}</g>')
    H = pad + sym_size - 10 + 250 + pad
    return svg(body, W, H)


def app_icon(spec=SYM):
    # Plantilla de icono macOS: lienzo 1024, tile 824 con radio ~185.
    rings, core = symbol_parts(spec, thin=1.0)
    s = 540 / 256
    o = (1024 - 540) / 2
    body = (f'<rect x="100" y="100" width="824" height="824" rx="185" fill="{INK}"/>\n'
            f'<g transform="translate({f(o)} {f(o)}) scale({f(s)})">\n'
            f'<path fill="{WHITE}" d="{rings}"/>\n<path fill="{GREEN_LIGHT}" d="{core}"/>\n</g>')
    return svg(body, 1024, 1024)


def write(name, content):
    with open(os.path.join(OUT, name), "w") as fh:
        fh.write(content)


if __name__ == "__main__":
    write("grant-symbol.svg", svg(symbol_body(SYM, INK, GREEN), 256, 256))
    write("grant-symbol-reversed.svg", svg(symbol_body(SYM, WHITE, GREEN_LIGHT, thin=1.0), 256, 256))
    write("grant-symbol-small.svg", svg(symbol_body(SMALL, INK, GREEN), 256, 256))
    write("grant-symbol-small-reversed.svg", svg(symbol_body(SMALL, WHITE, GREEN_LIGHT, thin=1.0), 256, 256))
    wm, end = wordmark_body(INK, 24)
    write("grant-wordmark.svg", svg(wm, end + 24, 256))
    write("grant-horizontal.svg", horizontal(INK, GREEN, INK))
    write("grant-horizontal-reversed.svg", horizontal(WHITE, GREEN_LIGHT, WHITE, thin=1.0))
    write("grant-stacked.svg", stacked(INK, GREEN, INK))
    write("grant-stacked-reversed.svg", stacked(WHITE, GREEN_LIGHT, WHITE, thin=1.0))
    write("grant-app-icon.svg", app_icon())
    write("grant-app-icon-small.svg", app_icon(SMALL))  # para 16 y 32 px
    print("masters escritos en", OUT)
