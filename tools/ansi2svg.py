#!/usr/bin/env python3
"""Draw a terminal capture as an SVG that GitHub shows inside a README.

usage: tools/ansi2svg.py CAPTURE [-o OUT] [--cols N] [--rows N] [--title TEXT]

CAPTURE is the `.ansi` file that `maekctl tui capture LABEL` saves: what
tmux's `capture-pane -e` prints, one line per screen row, with SGR escapes
for colour and weight. A style carries over from one line to the next, as
tmux writes it. The SVG has no script, no external font or image and no
foreignObject, so GitHub renders it in an <img>.

Each cell sits on a fixed grid. A run of text in one style is one <text>
whose width is forced with textLength, so the columns line up in whatever
monospace font the viewer has. Box-drawing and block characters are drawn
as rectangles and paths instead of glyphs, so borders and bars join with no
gap between rows or cells. The palette is fixed and dark. Bold, dim, italic,
underline, reverse, the 16 colours, the 256-colour palette and 24-bit
colour are honoured. Other escapes are dropped.

--cols and --rows fix the grid. By default it is as wide as the longest
line and as tall as the capture, without trailing blank lines. With --rows,
the last N lines are drawn, since a capture can hold scrollback above the
screen.
"""

import argparse
import re
import sys
import unicodedata
from typing import NamedTuple

CELL_W = 9
CELL_H = 19
FONT_SIZE = 15
BASELINE = 14
PAD = 18
RADIUS = 10
LIGHT = 1.25
HEAVY = 2.5
# How far a shape that reaches its cell's right or bottom edge goes past it,
# so that it overlaps its neighbour and no seam shows when the SVG is scaled.
EPS = 0.5
# How much of the foreground a dim cell keeps, mixed with its background.
DIM = 0.6

WINDOW_BG = "#0d1117"
WINDOW_EDGE = "#30363d"
DEFAULT_FG = "#e6edf3"
# The 16 colours, GitHub's dark terminal palette.
PALETTE16 = [
    "#484f58", "#ff7b72", "#3fb950", "#d29922", "#58a6ff", "#bc8cff", "#39c5cf", "#b1bac4",
    "#6e7681", "#ffa198", "#56d364", "#e3b341", "#79c0ff", "#d2a8ff", "#56d4dd", "#ffffff",
]
FONT = "ui-monospace, SFMono-Regular, 'SF Mono', Menlo, Consolas, 'DejaVu Sans Mono', 'Liberation Mono', monospace"


class Style(NamedTuple):
    fg: object = None  # None, a palette index, or an (r, g, b) tuple
    bg: object = None
    bold: bool = False
    dim: bool = False
    italic: bool = False
    underline: bool = False
    reverse: bool = False


PLAIN = Style()
ESCAPE = re.compile(r"\x1b\[([0-9;:?]*)([@-~])|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-Za-z]|\x1b.")


def sgr(style: Style, params: str) -> Style:
    """The style after one SGR escape with these parameters."""
    codes = [int(p) if p else 0 for p in re.split("[;:]", params)] if params else [0]
    s = style._asdict()
    i = 0
    while i < len(codes):
        c = codes[i]
        if c == 0:
            s = PLAIN._asdict()
        elif c == 1:
            s["bold"] = True
        elif c == 2:
            s["dim"] = True
        elif c == 3:
            s["italic"] = True
        elif c == 4:
            s["underline"] = True
        elif c == 7:
            s["reverse"] = True
        elif c == 22:
            s["bold"] = s["dim"] = False
        elif c == 23:
            s["italic"] = False
        elif c == 24:
            s["underline"] = False
        elif c == 27:
            s["reverse"] = False
        elif 30 <= c <= 37:
            s["fg"] = c - 30
        elif 40 <= c <= 47:
            s["bg"] = c - 40
        elif 90 <= c <= 97:
            s["fg"] = c - 90 + 8
        elif 100 <= c <= 107:
            s["bg"] = c - 100 + 8
        elif c == 39:
            s["fg"] = None
        elif c == 49:
            s["bg"] = None
        elif c in (38, 48) and i + 1 < len(codes):
            key = "fg" if c == 38 else "bg"
            if codes[i + 1] == 5 and i + 2 < len(codes):
                s[key] = codes[i + 2]
                i += 2
            elif codes[i + 1] == 2 and i + 4 < len(codes):
                s[key] = tuple(codes[i + 2:i + 5])
                i += 4
        i += 1
    return Style(**s)


def width(char: str) -> int:
    if unicodedata.combining(char):
        return 0
    return 2 if unicodedata.east_asian_width(char) in ("W", "F") else 1


def parse(text: str):
    """Rows of (char, style) cells. The second cell of a wide char is None."""
    rows = []
    style = PLAIN
    for line in text.split("\n"):
        line = line.rstrip("\r")
        row = []
        pos = 0
        for match in ESCAPE.finditer(line):
            row += cells(line[pos:match.start()], style)
            if match.group(2) == "m":
                style = sgr(style, match.group(1))
            pos = match.end()
        row += cells(line[pos:], style)
        rows.append(row)
    while rows and all(cell is None or cell[0] == " " for cell in rows[-1]):
        rows.pop()
    return rows


def cells(text: str, style: Style):
    out = []
    for char in text:
        w = width(char)
        if w == 0:
            continue
        out.append((char, style))
        if w == 2:
            out.append(None)
    return out


def colour(value, default):
    if value is None:
        return default
    if isinstance(value, tuple):
        return "#%02x%02x%02x" % value
    if value < 16:
        return PALETTE16[value]
    if value < 232:
        levels = [0, 95, 135, 175, 215, 255]
        n = value - 16
        return "#%02x%02x%02x" % (levels[n // 36], levels[n // 6 % 6], levels[n % 6])
    gray = 8 + 10 * (value - 232)
    return "#%02x%02x%02x" % (gray, gray, gray)


def mix(a: str, b: str, keep: float) -> str:
    """`keep` of colour a and the rest of colour b."""
    pa = [int(a[i:i + 2], 16) for i in (1, 3, 5)]
    pb = [int(b[i:i + 2], 16) for i in (1, 3, 5)]
    return "#%02x%02x%02x" % tuple(round(x * keep + y * (1 - keep)) for x, y in zip(pa, pb))


def paint(style: Style):
    """The (foreground, background) a cell is drawn in. A background of None is the window's."""
    fg = colour(style.fg, DEFAULT_FG)
    bg = None if style.bg is None else colour(style.bg, WINDOW_BG)
    if style.reverse:
        fg, bg = bg or WINDOW_BG, fg
    if style.dim:
        fg = mix(fg, bg or WINDOW_BG, DIM)
    return fg, bg


# Box drawing: which arms leave the cell's centre, Up, Down, Left, Right.
BOX = {}
for chars, weight in (("─│┌┐└┘├┤┬┴┼╴╵╶╷", LIGHT), ("━┃┏┓┗┛┣┫┳┻╋╸╹╺╻", HEAVY)):
    for char, arms in zip(chars, "lr ud dr dl ur ul udr udl dlr ulr udlr l u r d".split()):
        BOX[char] = (arms, weight)
ROUNDED = {"╭": "dr", "╮": "dl", "╯": "ul", "╰": "ur"}
# Block elements as (left, top, right, bottom) fractions of the cell.
BLOCKS = {"█": (0, 0, 1, 1), "▀": (0, 0, 1, 0.5), "▐": (0.5, 0, 1, 1), "▔": (0, 0, 1, 0.125), "▕": (0.875, 0, 1, 1)}
for n in range(1, 8):
    BLOCKS[chr(0x2580 + n)] = (0, 1 - n / 8, 1, 1)  # ▁ to ▇
    BLOCKS[chr(0x2590 - n)] = (0, 0, n / 8, 1)  # ▏ to ▉
QUADRANTS = {"▖": "c", "▗": "d", "▘": "a", "▝": "b", "▙": "acd", "▚": "ad", "▛": "abc", "▜": "abd", "▞": "bc", "▟": "bcd"}
QUADRANT_BOX = {"a": (0, 0, 0.5, 0.5), "b": (0.5, 0, 1, 0.5), "c": (0, 0.5, 0.5, 1), "d": (0.5, 0.5, 1, 1)}
SHADES = {"░": 0.25, "▒": 0.5, "▓": 0.75}


def drawn(char: str) -> bool:
    return char in BOX or char in ROUNDED or char in BLOCKS or char in QUADRANTS or char in SHADES


def rect(x0, y0, x1, y1, fill) -> str:
    """A filled rectangle from corner (x0, y0) to corner (x1, y1)."""
    return '<rect x="%s" y="%s" width="%s" height="%s" fill="%s"/>' % (num(x0), num(y0), num(x1 - x0), num(y1 - y0), fill)


def num(value: float) -> str:
    return ("%.2f" % value).rstrip("0").rstrip(".")


def shapes(char: str, x: float, y: float, cols: int, fg: str, bg: str):
    """The SVG for one drawn character spanning `cols` cells at (x, y)."""
    x1, y1 = x + CELL_W * cols, y + CELL_H
    if char in BLOCKS or char in QUADRANTS:
        boxes = [BLOCKS[char]] if char in BLOCKS else [QUADRANT_BOX[q] for q in QUADRANTS[char]]
        out = []
        for left, top, right, bottom in boxes:
            out.append(rect(
                x + (x1 - x) * left, y + CELL_H * top,
                x + (x1 - x) * right + (EPS if right == 1 else 0),
                y + CELL_H * bottom + (EPS if bottom == 1 else 0), fg))
        return out
    if char in SHADES:
        return [rect(x, y, x1 + EPS, y1 + EPS, mix(fg, bg or WINDOW_BG, SHADES[char]))]
    cx, cy = x + CELL_W / 2, y + CELL_H / 2
    if char in ROUNDED:
        r = min(CELL_W, CELL_H) / 2
        arms = ROUNDED[char]
        vy = y1 + EPS if "d" in arms else y
        hx = x1 + EPS if "r" in arms else x
        dy = r if "d" in arms else -r
        dx = r if "r" in arms else -r
        sweep = 1 if arms in ("dr", "ul") else 0
        d = "M%s,%s V%s A%s,%s 0 0 %d %s,%s H%s" % (
            num(cx), num(vy), num(cy + dy), num(r), num(r), sweep, num(cx + dx), num(cy), num(hx))
        return ['<path d="%s" fill="none" stroke="%s" stroke-width="%s" shape-rendering="geometricPrecision"/>'
                % (d, fg, num(LIGHT))]
    arms, weight = BOX[char]
    h = weight / 2
    out = []
    if "l" in arms or "r" in arms:
        left = x if "l" in arms else cx - h
        right = x1 + EPS if "r" in arms else cx + h
        out.append(rect(left, cy - h, right, cy + h, fg))
    if "u" in arms or "d" in arms:
        top = y if "u" in arms else cy - h
        bottom = y1 + EPS if "d" in arms else cy + h
        out.append(rect(cx - h, top, cx + h, bottom, fg))
    return out


def escape(text: str) -> str:
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def render(rows, cols: int, title: str) -> str:
    width_px = cols * CELL_W + 2 * PAD
    height_px = len(rows) * CELL_H + 2 * PAD
    backgrounds, figures, texts = [], [], []
    for r, row in enumerate(rows):
        y = PAD + r * CELL_H
        row = (row + [(" ", PLAIN)] * cols)[:cols]
        # Each item: (start column, span in cells, char, fg, bg, style).
        items = []
        for c, cell in enumerate(row):
            if cell is None:
                if items:
                    items[-1][1] += 1
                continue
            char, style = cell
            fg, bg = paint(style)
            items.append([c, 1, char, fg, bg, style])
        # Backgrounds, a rectangle per run of one colour.
        run = None
        for c, span, char, fg, bg, style in items + [[cols, 0, " ", None, None, PLAIN]]:
            if run and (bg != run[2] or c != run[1]):
                backgrounds.append(rect(PAD + run[0] * CELL_W, y, PAD + run[1] * CELL_W + EPS, y + CELL_H + EPS, run[2]))
                run = None
            if bg is not None:
                run = [run[0] if run else c, c + span, bg]
        # Drawn characters, with runs of one horizontal line or full block merged.
        i = 0
        while i < len(items):
            c, span, char, fg, bg, style = items[i]
            if not drawn(char):
                i += 1
                continue
            j = i
            if char in ("─", "━", "█"):
                while (j + 1 < len(items) and items[j + 1][2] == char and items[j + 1][3] == fg
                       and items[j + 1][0] == items[j][0] + items[j][1]):
                    j += 1
            end = items[j][0] + items[j][1]
            if j > i and char in BLOCKS:
                figures.append(rect(PAD + c * CELL_W, y, PAD + end * CELL_W + EPS, y + CELL_H + EPS, fg))
            elif j > i:
                h = BOX[char][1] / 2
                cy = y + CELL_H / 2
                figures.append(rect(PAD + c * CELL_W, cy - h, PAD + end * CELL_W + EPS, cy + h, fg))
            else:
                figures += shapes(char, PAD + c * CELL_W, y, span, fg, bg)
            i = j + 1
        # Text, one element per run of non-space characters in one style.
        i = 0
        while i < len(items):
            c, span, char, fg, bg, style = items[i]
            if char == " " or drawn(char):
                if style.underline:
                    texts.append(rect(PAD + c * CELL_W, y + CELL_H - 2, PAD + (c + span) * CELL_W + EPS, y + CELL_H - 1, fg))
                i += 1
                continue
            j = i
            while (j + 1 < len(items) and items[j + 1][2] != " " and not drawn(items[j + 1][2])
                   and items[j + 1][3] == fg and items[j + 1][5][2:6] == style[2:6]):
                j += 1
            end = items[j][0] + items[j][1]
            text = "".join(item[2] for item in items[i:j + 1])
            attrs = ['x="%s"' % num(PAD + c * CELL_W), 'y="%s"' % num(y + BASELINE),
                     'textLength="%s"' % num((end - c) * CELL_W), 'lengthAdjust="spacingAndGlyphs"',
                     'fill="%s"' % fg]
            if style.bold:
                attrs.append('font-weight="bold"')
            if style.italic:
                attrs.append('font-style="italic"')
            texts.append("<text %s>%s</text>" % (" ".join(attrs), escape(text)))
            if style.underline:
                texts.append(rect(PAD + c * CELL_W, y + CELL_H - 2, PAD + end * CELL_W + EPS, y + CELL_H - 1, fg))
            i = j + 1
    head = (
        '<svg xmlns="http://www.w3.org/2000/svg" width="%d" height="%d" viewBox="0 0 %d %d" role="img" aria-label="%s">\n'
        "<title>%s</title>\n"
        '<rect x="0.5" y="0.5" width="%d" height="%d" rx="%d" fill="%s" stroke="%s"/>\n'
        % (width_px, height_px, width_px, height_px, escape(title), escape(title),
           width_px - 1, height_px - 1, RADIUS, WINDOW_BG, WINDOW_EDGE)
    )
    body = (
        # Crisp edges, as a terminal draws cells: shapes that abut at a
        # fraction of a pixel leave no faint seam when the SVG is scaled.
        '<g shape-rendering="crispEdges">\n%s\n</g>\n<g shape-rendering="crispEdges">\n%s\n</g>\n'
        '<g font-family="%s" font-size="%d">\n%s\n</g>\n'
        % ("\n".join(backgrounds), "\n".join(figures), escape(FONT), FONT_SIZE, "\n".join(texts))
    )
    return head + body + "</svg>\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("capture", help="a .ansi file from `maekctl tui capture`")
    parser.add_argument("-o", "--output", help="the SVG to write (default: stdout)")
    parser.add_argument("--cols", type=int, help="grid width in cells (default: the longest line)")
    parser.add_argument("--rows", type=int, help="grid height in cells, the last N lines (default: all)")
    parser.add_argument("--title", default="terminal", help="the SVG's title and accessible name")
    args = parser.parse_args()
    with open(args.capture, encoding="utf-8") as f:
        rows = parse(f.read())
    if args.rows:
        rows = rows[-args.rows:]
    cols = args.cols or max((len(row) for row in rows), default=0)
    svg = render(rows, cols, args.title)
    if args.output:
        with open(args.output, "w", encoding="utf-8") as f:
            f.write(svg)
    else:
        sys.stdout.write(svg)
    return 0


if __name__ == "__main__":
    sys.exit(main())
