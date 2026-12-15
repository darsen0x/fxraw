#!/usr/bin/env python3
"""
Generate exact 33x33x33 and 65x65x65 .cube 3D LUTs of Ricoh GR II Positive Film
directly from the extracted firmware parameters (A:/isp/IQ.bin of rg2_v003.frm),
implementing the exact GR II Standard -> GR II Positive Film transform:
  c_std -> T_std^-1 -> H_std^-1 -> (M_pos * M_std^-1) -> H_pos -> T_pos -> c_pos

Then verify trilinear lookup accuracy of both .cube files against the exact
forward GR II firmware model.
"""
from __future__ import annotations
import json
import math
import random
from pathlib import Path

RAW_PATH = Path("work/positive-film/gr2-positive-film-raw.json")
OUT_DIR = Path("work/positive-film")

BT601 = [
    [77.0 / 256.0, 150.0 / 256.0, 29.0 / 256.0],
    [-43.0 / 256.0, -85.0 / 256.0, 128.0 / 256.0],
    [128.0 / 256.0, -107.0 / 256.0, -21.0 / 256.0],
]
QUADRANT_AT = [0, 3, 2, 1]


def to_3x3(flat: list[int], div: float) -> list[list[float]]:
    return [[flat[r * 3 + c] / div for c in range(3)] for r in range(3)]


def matmul(a: list[list[float]], b: list[list[float]]) -> list[list[float]]:
    return [[sum(a[r][k] * b[k][c] for k in range(3)) for c in range(3)] for r in range(3)]


def matvec(m: list[list[float]], v: list[float]) -> list[float]:
    return [sum(m[r][c] * v[c] for c in range(3)) for r in range(3)]


def inv3(m: list[list[float]]) -> list[list[float]]:
    def cof(r: int, c: int) -> float:
        r1, r2 = (r + 1) % 3, (r + 2) % 3
        c1, c2 = (c + 1) % 3, (c + 2) % 3
        return m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]

    det = sum(m[0][c] * cof(0, c) for c in range(3))
    return [[cof(c, r) / det for c in range(3)] for r in range(3)]


def hue_coord(v: list[float]) -> float | None:
    cb = BT601[1][0] * v[0] + BT601[1][1] * v[1] + BT601[1][2] * v[2]
    cr = BT601[2][0] * v[0] + BT601[2][1] * v[1] + BT601[2][2] * v[2]
    if cr >= 0.0:
        if cb >= 0.0:
            q, a, b = 0, cr, cb
        else:
            q, a, b = 3, -cb, cr
    else:
        if cb >= 0.0:
            q, a, b = 1, cb, -cr
        else:
            q, a, b = 2, -cr, -cb
    if a + b <= 1e-12:
        return None
    return q * 2048.0 + 2048.0 * b / (a + b)


def bank_at(hset: dict, coord: float) -> int:
    quarter = min(int(coord // 2048.0), 3)
    q = QUADRANT_AT[quarter]
    x = math.floor(coord - 2048.0 * quarter)
    bounds = hset["bounds"][q * 4 : q * 4 + 4]
    n = 4
    for idx, b in enumerate(bounds):
        if x >= b:
            n = idx
            break
    return hset["selectors"][5 * q + n]


def sample_curve(c255: list[int], x: float) -> float:
    x = max(0.0, min(1.0, x)) * 1023.0
    j = min(math.floor(x), 1022)
    f = x - j
    return (c255[j] * (1.0 - f) + c255[j + 1] * f) / 255.0


def inv_curve(c255: list[int], y: float) -> float:
    y255 = max(0.0, min(1.0, y)) * 255.0
    first = next((i for i, v in enumerate(c255) if float(v) >= y255), 1023)
    if float(c255[first]) == y255:
        last = 1023 - next(i for i, v in enumerate(reversed(c255)) if float(v) == y255)
        return (first + last) / 2.0 / 1023.0
    if first == 0:
        return 0.0
    a, b = float(c255[first - 1]), float(c255[first])
    return ((first - 1) + (y255 - a) / (b - a)) / 1023.0


def trilinear(table: list[tuple[float, float, float]], size: int, rgb: list[float]) -> list[float]:
    r, g, b = [max(0.0, min(1.0, c)) * (size - 1) for c in rgb]
    r0, g0, b0 = min(int(r), size - 2), min(int(g), size - 2), min(int(b), size - 2)
    dr, dg, db = r - r0, g - g0, b - b0

    def at(ri: int, gi: int, bi: int) -> tuple[float, float, float]:
        return table[(bi * size + gi) * size + ri]

    out = [0.0, 0.0, 0.0]
    for bi, wb in ((b0, 1.0 - db), (b0 + 1, db)):
        for gi, wg in ((g0, 1.0 - dg), (g0 + 1, dg)):
            for ri, wr in ((r0, 1.0 - dr), (r0 + 1, dr)):
                w = wb * wg * wr
                val = at(ri, gi, bi)
                out[0] += w * val[0]
                out[1] += w * val[1]
                out[2] += w * val[2]
    return out


def main() -> None:
    raw = json.loads(RAW_PATH.read_text(encoding="utf-8"))

    std_m = to_3x3(raw["standard"]["color_matrix_q8"], 256.0)
    pos_m = to_3x3(raw["positive_film"]["color_matrix_q8"], 256.0)
    rel_m = matmul(pos_m, inv3(std_m))

    std_h = raw["standard"]["hue_set"]
    pos_h = raw["positive_film"]["hue_set"]
    std_banks = [to_3x3(b, 1024.0) for b in std_h["banks_q10"]]
    std_banks_inv = [inv3(m) for m in std_banks]
    pos_banks = [to_3x3(b, 1024.0) for b in pos_h["banks_q10"]]

    std_c = raw["standard"]["tone_curve_1024_to_8bit"]
    pos_c = raw["positive_film"]["tone_curve_1024_to_8bit"]

    def std_to_pos(c_std: list[float]) -> tuple[float, float, float]:
        y_std = [inv_curve(std_c, v) for v in c_std]
        coord = hue_coord(y_std)
        if coord is not None:
            b0 = bank_at(std_h, coord)
            x_std = matvec(std_banks_inv[b0], y_std)
            c1 = hue_coord(x_std)
            if c1 is not None and bank_at(std_h, c1) != b0:
                b1 = bank_at(std_h, c1)
                cand = matvec(std_banks_inv[b1], y_std)
                c2 = hue_coord(cand)
                if c2 is not None and bank_at(std_h, c2) == b1:
                    x_std = cand
        else:
            x_std = y_std
        x_pos = [max(0.0, x) for x in matvec(rel_m, x_std)]
        cp = hue_coord(x_pos)
        if cp is not None:
            y_pos = [max(0.0, x) for x in matvec(pos_banks[bank_at(pos_h, cp)], x_pos)]
        else:
            y_pos = x_pos
        return (
            sample_curve(pos_c, y_pos[0]),
            sample_curve(pos_c, y_pos[1]),
            sample_curve(pos_c, y_pos[2]),
        )

    def forward_gr2(raw_rgb: list[float], mode: str) -> list[float] | None:
        m = std_m if mode == "standard" else pos_m
        h = std_h if mode == "standard" else pos_h
        banks = std_banks if mode == "standard" else pos_banks
        c255 = std_c if mode == "standard" else pos_c
        v = matvec(m, raw_rgb)
        if min(v) <= 0.0 or max(v) >= 0.95:
            return None
        coord = hue_coord(v)
        if coord is not None:
            v = matvec(banks[bank_at(h, coord)], v)
        if min(v) <= 0.0 or max(v) >= 0.95:
            return None
        return [sample_curve(c255, x) for x in v]

    # Prepare validation set of 500+ valid GR II raw colors
    random.seed(42)
    validation = []
    for _ in range(1500):
        raw_rgb = [random.uniform(0.02, 0.5) for _ in range(3)]
        c_s = forward_gr2(raw_rgb, "standard")
        c_p = forward_gr2(raw_rgb, "positive_film")
        if c_s is not None and c_p is not None:
            validation.append((c_s, c_p))

    for size in (33, 65):
        table: list[tuple[float, float, float]] = []
        denom = float(size - 1)
        # Precompute 1D inv_curve values for speed
        inv_vals = [inv_curve(std_c, i / denom) for i in range(size)]
        for bi in range(size):
            b_lin = inv_vals[bi]
            for gi in range(size):
                g_lin = inv_vals[gi]
                for ri in range(size):
                    y_std = [inv_vals[ri], g_lin, b_lin]
                    coord = hue_coord(y_std)
                    if coord is not None:
                        b0 = bank_at(std_h, coord)
                        x_std = matvec(std_banks_inv[b0], y_std)
                        c1 = hue_coord(x_std)
                        if c1 is not None and bank_at(std_h, c1) != b0:
                            b1 = bank_at(std_h, c1)
                            cand = matvec(std_banks_inv[b1], y_std)
                            c2 = hue_coord(cand)
                            if c2 is not None and bank_at(std_h, c2) == b1:
                                x_std = cand
                    else:
                        x_std = y_std
                    x_pos = [max(0.0, x) for x in matvec(rel_m, x_std)]
                    cp = hue_coord(x_pos)
                    if cp is not None:
                        y_pos = [max(0.0, x) for x in matvec(pos_banks[bank_at(pos_h, cp)], x_pos)]
                    else:
                        y_pos = x_pos
                    table.append(
                        (
                            sample_curve(pos_c, y_pos[0]),
                            sample_curve(pos_c, y_pos[1]),
                            sample_curve(pos_c, y_pos[2]),
                        )
                    )

        # Sanity check endpoints
        assert table[0] == (0.0, 0.0, 0.0), f"Black point mismatch: {table[0]}"
        assert all(abs(c - 1.0) < 1e-6 for c in table[-1]), f"White point mismatch: {table[-1]}"
        assert all(0.0 <= c <= 1.0 and math.isfinite(c) for rgb in table for c in rgb)

        out_path = OUT_DIR / f"ricoh-gr2-positive-film-{size}.cube"
        lines = [
            f'TITLE "Ricoh GR II Positive Film (v3.00)"',
            "# Extracted from official Ricoh GR II firmware v3.00 (rg2_v003.frm / A:/isp/IQ.bin)",
            "# Input: Standard sRGB JPEG/developed image | Output: GR II Positive Film",
            f"LUT_3D_SIZE {size}",
            "DOMAIN_MIN 0.0 0.0 0.0",
            "DOMAIN_MAX 1.0 1.0 1.0",
            "",
        ]
        lines.extend(f"{r:.6f} {g:.6f} {b:.6f}" for r, g, b in table)
        out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")

        # Measure trilinear LUT accuracy against exact GR II hardware pipeline
        errs = []
        for c_s, c_p in validation:
            est = trilinear(table, size, c_s)
            errs.append(max(abs(a - b) for a, b in zip(c_p, est)))
        errs.sort()
        print(
            f"Wrote {out_path} ({out_path.stat().st_size:,} bytes) | "
            f"n={len(errs)} | median={errs[len(errs)//2]*255:.2f}/255, "
            f"p95={errs[int(len(errs)*0.95)]*255:.2f}/255, max={errs[-1]*255:.2f}/255"
        )


if __name__ == "__main__":
    main()
