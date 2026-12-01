#!/usr/bin/env python3
"""Render Retina PNG screenshots of corona directly from `corona --demo-frame`."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
CORONA_BIN = ROOT / "target" / "release" / "corona"

FONT_REG_PATH = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
FONT_BOLD_PATH = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf"

SGR_RE = re.compile(r"\033\[([0-9;]*)m")
HBLOCKS = {"▏": 1, "▎": 2, "▍": 3, "▌": 4, "▋": 5, "▊": 6, "▉": 7}
VBLOCKS = {"▁": 1, "▂": 2, "▃": 3, "▄": 4, "▅": 5, "▆": 6, "▇": 7}

SCALE = 2
CELL_W = 9 * SCALE
CELL_H = 19 * SCALE
FONT_SIZE = 13 * SCALE

THEME_CANVAS: dict[str, tuple[tuple[int, int, int], tuple[int, int, int], tuple[int, int, int], tuple[int, int, int]]] = {
    # name: (canvas_bg, border, muted, accent)
    "amber": ((13, 12, 10), (100, 90, 76), (156, 144, 128), (248, 184, 62)),
    "obsidian": ((11, 13, 17), (76, 82, 92), (138, 144, 156), (124, 212, 232)),
    "midnight": ((10, 14, 24), (66, 84, 122), (128, 146, 182), (112, 224, 244)),
    "tokyo": ((12, 13, 24), (82, 88, 136), (140, 148, 194), (122, 162, 247)),
    "synthwave": ((14, 10, 24), (112, 76, 144), (168, 132, 198), (255, 112, 214)),
    "jade": ((10, 18, 15), (66, 108, 92), (128, 172, 154), (92, 226, 168)),
    "nord": ((22, 27, 36), (82, 96, 120), (142, 156, 180), (136, 192, 208)),
    "catppuccin": ((18, 18, 28), (94, 98, 128), (156, 160, 188), (180, 190, 254)),
    "cyberpunk": ((6, 6, 10), (74, 78, 96), (138, 144, 168), (252, 238, 10)),
}


def _load_fonts() -> tuple[ImageFont.FreeTypeFont, ImageFont.FreeTypeFont, ImageFont.FreeTypeFont]:
    reg = ImageFont.truetype(FONT_REG_PATH, FONT_SIZE)
    bold = ImageFont.truetype(FONT_BOLD_PATH, FONT_SIZE)
    lbl = ImageFont.truetype(FONT_BOLD_PATH, 12 * SCALE)
    return reg, bold, lbl


def _lerp(a: tuple[int, int, int], b: tuple[int, int, int], t: float) -> tuple[int, int, int]:
    return (
        int(round(a[0] + (b[0] - a[0]) * t)),
        int(round(a[1] + (b[1] - a[1]) * t)),
        int(round(a[2] + (b[2] - a[2]) * t)),
    )


def parse_ansi_line(
    line: str,
    default_fg: tuple[int, int, int],
    default_bg: tuple[int, int, int],
) -> list[tuple[str, tuple[int, int, int], tuple[int, int, int], bool]]:
    cells: list[tuple[str, tuple[int, int, int], tuple[int, int, int], bool]] = []
    cur_fg = default_fg
    cur_bg = default_bg
    cur_bold = False
    i = 0
    n = len(line)
    while i < n:
        if line[i] == "\033":
            m = SGR_RE.match(line, i)
            if m:
                codes = [int(c) for c in m.group(1).split(";") if c] if m.group(1) else [0]
                k = 0
                while k < len(codes):
                    c = codes[k]
                    if c == 0:
                        cur_fg = default_fg
                        cur_bg = default_bg
                        cur_bold = False
                    elif c == 1:
                        cur_bold = True
                    elif c == 22:
                        cur_bold = False
                    elif c == 38 and k + 4 < len(codes) and codes[k + 1] == 2:
                        cur_fg = (codes[k + 2], codes[k + 3], codes[k + 4])
                        k += 4
                    elif c == 48 and k + 4 < len(codes) and codes[k + 1] == 2:
                        cur_bg = (codes[k + 2], codes[k + 3], codes[k + 4])
                        k += 4
                    k += 1
                i = m.end()
                continue
        cells.append((line[i], cur_fg, cur_bg, cur_bold))
        i += 1
    return cells


def draw_terminal_lines(
    draw: ImageDraw.ImageDraw,
    lines: list[str],
    x0: int,
    y0: int,
    canvas_bg: tuple[int, int, int],
    default_fg: tuple[int, int, int],
    font_reg: ImageFont.FreeTypeFont,
    font_bold: ImageFont.FreeTypeFont,
) -> None:
    stroke = max(1, int(round(1.3 * SCALE)))
    parsed_rows = [parse_ansi_line(line, default_fg, canvas_bg) for line in lines]
    has_vblock = [any(ch in VBLOCKS for ch, _, _, _ in row) for row in parsed_rows]

    for row_idx, cells in enumerate(parsed_rows):
        cy = y0 + row_idx * CELL_H
        is_wave_row = has_vblock[row_idx] or (row_idx > 0 and has_vblock[row_idx - 1])
        for col_idx, (ch, fg_col, bg_col, is_bold) in enumerate(cells):
            cx = x0 + col_idx * CELL_W
            x1 = cx + CELL_W
            y1 = cy + CELL_H

            if bg_col != canvas_bg:
                draw.rectangle([cx, cy, x1, y1], fill=bg_col)

            # Powerline pill endcaps & chevrons
            if ch == "\ue0b6":
                r = CELL_H // 2
                draw.pieslice([cx, cy, cx + 2 * r, y1], 90, 270, fill=fg_col)
                if cx + r < x1:
                    draw.rectangle([cx + r, cy, x1, y1], fill=fg_col)
                continue
            if ch == "\ue0b4":
                r = CELL_H // 2
                draw.pieslice([x1 - 2 * r, cy, x1, y1], 270, 90, fill=fg_col)
                if cx < x1 - r:
                    draw.rectangle([cx, cy, x1 - r, y1], fill=fg_col)
                continue
            if ch == "\ue0b0":
                draw.polygon([(cx, cy), (x1, cy + CELL_H // 2), (cx, y1)], fill=fg_col)
                continue
            if ch == "▐":
                draw.rectangle([cx + CELL_W // 2, cy, x1, y1], fill=fg_col)
                continue
            if ch == "▌":
                draw.rectangle([cx, cy, cx + CELL_W // 2, y1], fill=fg_col)
                continue

            # Full block: seamless vertical waveform cell in chart rows, padded gauge cell in bar rows
            if ch == "█":
                if not is_wave_row and bg_col != canvas_bg:
                    pad_v = 2 * SCALE
                    draw.rectangle([cx, cy + pad_v, x1, y1 - pad_v], fill=fg_col)
                else:
                    draw.rectangle([cx, cy, x1, y1], fill=fg_col)
                continue
            if ch in HBLOCKS:
                frac = HBLOCKS[ch] / 8.0
                bw = max(1, int(round(CELL_W * frac)))
                pad_v = 2 * SCALE
                draw.rectangle([cx, cy + pad_v, cx + bw, y1 - pad_v], fill=fg_col)
                continue
            if ch in VBLOCKS:
                frac = VBLOCKS[ch] / 8.0
                bh = max(1, int(round(CELL_H * frac)))
                draw.rectangle([cx, y1 - bh, x1, y1], fill=fg_col)
                continue
            if ch in ("░", "▒", "▓"):
                alpha = {"░": 0.28, "▒": 0.52, "▓": 0.76}[ch]
                col = _lerp(bg_col, fg_col, alpha)
                pad_v = 2 * SCALE
                draw.rectangle([cx, cy + pad_v, x1, y1 - pad_v], fill=col)
                continue

            mid_x = cx + CELL_W // 2
            mid_y = cy + CELL_H // 2
            if ch == "─":
                draw.line([(cx, mid_y), (x1, mid_y)], fill=fg_col, width=stroke)
                continue
            if ch == "│":
                draw.line([(mid_x, cy), (mid_x, y1)], fill=fg_col, width=stroke)
                continue
            if ch == "╭":
                draw.arc([mid_x, mid_y, x1 + (x1 - mid_x), y1 + (y1 - mid_y)], 180, 270, fill=fg_col, width=stroke)
                continue
            if ch == "╮":
                draw.arc([cx - (mid_x - cx), mid_y, mid_x, y1 + (y1 - mid_y)], 270, 360, fill=fg_col, width=stroke)
                continue
            if ch == "╰":
                draw.arc([mid_x, cy - (mid_y - cy), x1 + (x1 - mid_x), mid_y], 90, 180, fill=fg_col, width=stroke)
                continue
            if ch == "╯":
                draw.arc([cx - (mid_x - cx), cy - (mid_y - cy), mid_x, mid_y], 0, 90, fill=fg_col, width=stroke)
                continue
            if ch == "├":
                draw.line([(mid_x, cy), (mid_x, y1)], fill=fg_col, width=stroke)
                draw.line([(mid_x, mid_y), (x1, mid_y)], fill=fg_col, width=stroke)
                continue
            if ch == "┤":
                draw.line([(mid_x, cy), (mid_x, y1)], fill=fg_col, width=stroke)
                draw.line([(cx, mid_y), (mid_x, mid_y)], fill=fg_col, width=stroke)
                continue
            if ch == "┬":
                draw.line([(cx, mid_y), (x1, mid_y)], fill=fg_col, width=stroke)
                draw.line([(mid_x, mid_y), (mid_x, y1)], fill=fg_col, width=stroke)
                continue
            if ch == "┴":
                draw.line([(cx, mid_y), (x1, mid_y)], fill=fg_col, width=stroke)
                draw.line([(mid_x, cy), (mid_x, mid_y)], fill=fg_col, width=stroke)
                continue
            if ch == "┼":
                draw.line([(cx, mid_y), (x1, mid_y)], fill=fg_col, width=stroke)
                draw.line([(mid_x, cy), (mid_x, y1)], fill=fg_col, width=stroke)
                continue

            if ch == "●":
                rad = int(3.2 * SCALE)
                draw.ellipse([mid_x - rad, mid_y - rad, mid_x + rad, mid_y + rad], fill=fg_col)
                continue
            if ch == "·":
                rad = int(1.4 * SCALE)
                draw.ellipse([mid_x - rad, mid_y - rad, mid_x + rad, mid_y + rad], fill=fg_col)
                continue
            if ch == "◆":
                rad = int(3.6 * SCALE)
                draw.polygon([(mid_x, mid_y - rad), (mid_x + rad, mid_y), (mid_x, mid_y + rad), (mid_x - rad, mid_y)], fill=fg_col)
                continue
            if ch == "◇":
                rad = int(3.6 * SCALE)
                pts = [(mid_x, mid_y - rad), (mid_x + rad, mid_y), (mid_x, mid_y + rad), (mid_x - rad, mid_y)]
                draw.line(pts + [pts[0]], fill=fg_col, width=stroke)
                continue
            if ch == "◈":
                rad = int(3.8 * SCALE)
                ir = int(1.4 * SCALE)
                pts = [(mid_x, mid_y - rad), (mid_x + rad, mid_y), (mid_x, mid_y + rad), (mid_x - rad, mid_y)]
                draw.line(pts + [pts[0]], fill=fg_col, width=stroke)
                draw.ellipse([mid_x - ir, mid_y - ir, mid_x + ir, mid_y + ir], fill=fg_col)
                continue
            if ch == "⬡" or ch == "⬢":
                rad = int(4.0 * SCALE)
                pts = [
                    (mid_x, mid_y - rad),
                    (mid_x + int(rad * 0.88), mid_y - rad // 2),
                    (mid_x + int(rad * 0.88), mid_y + rad // 2),
                    (mid_x, mid_y + rad),
                    (mid_x - int(rad * 0.88), mid_y + rad // 2),
                    (mid_x - int(rad * 0.88), mid_y - rad // 2),
                ]
                if ch == "⬢":
                    draw.polygon(pts, fill=fg_col)
                else:
                    draw.line(pts + [pts[0]], fill=fg_col, width=max(1, int(round(1.2 * SCALE))))
                continue
            if ch in ("✦", "✶", "✷"):
                rad = int(4.4 * SCALE)
                ir = int(1.4 * SCALE)
                pts = [
                    (mid_x, mid_y - rad),
                    (mid_x + ir, mid_y - ir),
                    (mid_x + rad, mid_y),
                    (mid_x + ir, mid_y + ir),
                    (mid_x, mid_y + rad),
                    (mid_x - ir, mid_y + ir),
                    (mid_x - rad, mid_y),
                    (mid_x - ir, mid_y - ir),
                ]
                draw.polygon(pts, fill=fg_col)
                continue
            if 0x2800 <= ord(ch) <= 0x28FF:
                bits = ord(ch) - 0x2800
                dot_r = max(1, int(round(1.2 * SCALE)))
                col_xs = (cx + int(round(CELL_W * 0.30)), cx + int(round(CELL_W * 0.70)))
                row_ys = (
                    cy + int(round(CELL_H * 0.22)),
                    cy + int(round(CELL_H * 0.41)),
                    cy + int(round(CELL_H * 0.60)),
                    cy + int(round(CELL_H * 0.79)),
                )
                for mask, bc, br in (
                    (0x01, 0, 0), (0x02, 0, 1), (0x04, 0, 2), (0x40, 0, 3),
                    (0x08, 1, 0), (0x10, 1, 1), (0x20, 1, 2), (0x80, 1, 3),
                ):
                    if bits & mask:
                        bx, by = col_xs[bc], row_ys[br]
                        draw.ellipse([bx - dot_r, by - dot_r, bx + dot_r, by + dot_r], fill=fg_col)
                continue

            if ch == " ":
                continue

            font = font_bold if is_bold else font_reg
            draw.text((cx, cy + 2 * SCALE), ch, fill=fg_col, font=font)


def capture_demo(theme: str, cols: int, rows: int) -> list[str]:
    res = subprocess.run(
        [
            str(CORONA_BIN),
            "--demo-frame",
            "--theme",
            theme,
            "--caps",
            "round",
            "--cols",
            str(cols),
            "--rows",
            str(rows),
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    lines = res.stdout.splitlines()
    # Trim trailing blank lines while keeping at least the rendered frame
    while lines and not SGR_RE.sub("", lines[-1]).strip():
        lines.pop()
    return lines


def render_window_card(theme: str, cols: int, rows: int, title: str) -> Image.Image:
    font_reg, font_bold, font_lbl = _load_fonts()
    canvas_bg, border_col, muted_col, _ = THEME_CANVAS[theme]
    lines = capture_demo(theme, cols, rows)

    pad_x = 16 * SCALE
    pad_y = 14 * SCALE
    chrome_h = 26 * SCALE
    width = pad_x * 2 + cols * CELL_W
    height = chrome_h + pad_y * 2 + len(lines) * CELL_H

    img = Image.new("RGB", (width, height), canvas_bg)
    draw = ImageDraw.Draw(img)

    draw.rectangle([0, 0, width, chrome_h], fill=_lerp(canvas_bg, border_col, 0.25))
    dot_y = chrome_h // 2
    for idx, col in enumerate(((255, 95, 86), (255, 189, 46), (39, 201, 63))):
        dx = 15 * SCALE + idx * 15 * SCALE
        r = 5 * SCALE
        draw.ellipse([dx - r, dot_y - r, dx + r, dot_y + r], fill=col)
    draw.text((70 * SCALE, 6 * SCALE), title, fill=muted_col, font=font_lbl)

    draw_terminal_lines(draw, lines, pad_x, chrome_h + pad_y, canvas_bg, (230, 236, 244), font_reg, font_bold)
    return img


def render_hero(path: Path) -> None:
    img = render_window_card(
        "obsidian",
        cols=128,
        rows=23,
        title="corona — NVIDIA GPU & Flare inference telemetry (obsidian)",
    )
    out = img.resize((img.width // SCALE, img.height // SCALE), Image.Resampling.LANCZOS)
    out.save(path, optimize=True)


def render_themes_grid(path: Path) -> None:
    themes = ("amber", "cyberpunk", "synthwave", "midnight", "tokyo", "nord")
    cards = [
        render_window_card(
            t,
            cols=108,
            rows=30,
            title=f"corona --theme {t}",
        )
        for t in themes
    ]
    cw = max(c.width for c in cards)
    ch = max(c.height for c in cards)
    pad = 16 * SCALE
    gap = 16 * SCALE
    cols_n = 2
    rows_n = 3
    total_w = pad * 2 + cw * cols_n + gap * (cols_n - 1)
    total_h = pad * 2 + ch * rows_n + gap * (rows_n - 1)

    grid = Image.new("RGB", (total_w, total_h), (8, 9, 13))
    for idx, card in enumerate(cards):
        r, c = divmod(idx, cols_n)
        px = pad + c * (cw + gap)
        py = pad + r * (ch + gap)
        grid.paste(card, (px, py))

    target_w = 1600
    target_h = int(round(total_h * (target_w / total_w)))
    out = grid.resize((target_w, target_h), Image.Resampling.LANCZOS)
    out.save(path, optimize=True)


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    render_hero(ASSETS / "hero.png")
    render_themes_grid(ASSETS / "themes.png")
    for p in sorted(ASSETS.glob("*.png")):
        print(f"Generated {p} ({p.stat().st_size // 1024} KB)")


if __name__ == "__main__":
    main()
