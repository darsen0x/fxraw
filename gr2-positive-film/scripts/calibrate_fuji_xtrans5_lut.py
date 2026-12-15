#!/usr/bin/env python3
"""
Generate the final, exposure-neutral (0 EV bias) Fujifilm X-Trans 5 (X100VI / X-T5)
Provia -> Ricoh GR II Positive Film 3D LUTs (33^3 and 65^3), calibrated on the
exposure-matched DPReview X-T5 Provia & GR II Standard studio shots (White 221 vs 221,
Neutral 5: 110 vs 110) and cross-validated on the X100VI studio shot!
"""
from __future__ import annotations
import json
import math
from pathlib import Path
import numpy as np

CC_PATH = Path("work/dpreview/cc_patches.json")
RAW_FW_PATH = Path("work/positive-film/gr2-positive-film-raw.json")
OUT_DIR = Path("work/positive-film")

BT601 = np.array([[77, 150, 29], [-43, -85, 128], [128, -107, -21]], dtype=float) / 256.0
QUADRANT_AT = [0, 3, 2, 1]
SIGMA = 0.45
LAM = 0.015

M_SRGB_XYZ = np.array([
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
])
D65 = np.array([0.95047, 1.00000, 1.08883])


def srgb_to_lin(v: np.ndarray) -> np.ndarray:
    return np.where(v <= 0.04045, v / 12.92, ((v + 0.055) / 1.055) ** 2.4)


def lin_to_srgb(v: np.ndarray) -> np.ndarray:
    v = np.clip(v, 0.0, 1.0)
    return np.where(v <= 0.0031308, 12.92 * v, 1.055 * (v ** (1.0 / 2.4)) - 0.055)


def srgb_to_lab(rgb: np.ndarray) -> np.ndarray:
    rgb = np.clip(rgb, 0.0, 1.0)
    xyz = (srgb_to_lin(rgb) @ M_SRGB_XYZ.T) / D65
    f = np.where(xyz > (6 / 29) ** 3, np.cbrt(xyz), xyz / (3 * (6 / 29) ** 2) + 4 / 29)
    return np.stack([116 * f[:, 1] - 16, 500 * (f[:, 0] - f[:, 1]), 200 * (f[:, 1] - f[:, 2])], axis=1)


def de76(a: np.ndarray, b: np.ndarray) -> np.ndarray:
    return np.linalg.norm(srgb_to_lab(a) - srgb_to_lab(b), axis=1)


def pchip_slopes(x: np.ndarray, y: np.ndarray) -> np.ndarray:
    n = len(x)
    h = np.diff(x)
    d = np.diff(y) / h
    m = np.zeros(n)
    for i in range(1, n - 1):
        if d[i - 1] * d[i] > 0:
            w1, w2 = 2 * h[i] + h[i - 1], h[i] + 2 * h[i - 1]
            m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i])
    m[0] = ((2 * h[0] + h[1]) * d[0] - h[0] * d[1]) / (h[0] + h[1])
    m[0] = 0.0 if m[0] * d[0] <= 0 else np.clip(m[0], -3 * abs(d[0]), 3 * abs(d[0]))
    m[-1] = ((2 * h[-1] + h[-2]) * d[-1] - h[-1] * d[-2]) / (h[-1] + h[-2])
    m[-1] = 0.0 if m[-1] * d[-1] <= 0 else np.clip(m[-1], -3 * abs(d[-1]), 3 * abs(d[-1]))
    return m


def rbf_kernel(A: np.ndarray, B: np.ndarray) -> np.ndarray:
    d2 = np.sum((A[:, None, :] - B[None, :, :]) ** 2, axis=2)
    return np.exp(-d2 / (2.0 * SIGMA ** 2))


def main() -> None:
    cc = json.loads(CC_PATH.read_text(encoding="utf-8"))
    gr2_std = np.array(cc["gr2_std"], dtype=float) / 255.0
    xt5_prov = np.array(cc["xt5_provia"], dtype=float) / 255.0
    x100_prov = np.array(cc["x100vi_provia"], dtype=float) / 255.0
    # Exposure-matched X100VI (+0.38 EV to match X-T5 / GR II studio exposure)
    x100_exp_matched = lin_to_srgb(srgb_to_lin(x100_prov) * 1.305)

    raw = json.loads(RAW_FW_PATH.read_text(encoding="utf-8"))
    std_m = np.array(raw["standard"]["color_matrix_q8"], dtype=float).reshape(3, 3) / 256.0
    pos_m = np.array(raw["positive_film"]["color_matrix_q8"], dtype=float).reshape(3, 3) / 256.0
    rel_m = pos_m @ np.linalg.inv(std_m)
    std_h = raw["standard"]["hue_set"]
    pos_h = raw["positive_film"]["hue_set"]
    std_banks_inv = np.array([np.linalg.inv(np.array(b, dtype=float).reshape(3, 3) / 1024.0) for b in std_h["banks_q10"]])
    pos_banks = np.array([np.array(b, dtype=float).reshape(3, 3) / 1024.0 for b in pos_h["banks_q10"]])
    std_c = np.array(raw["standard"]["tone_curve_1024_to_8bit"], dtype=float)
    pos_c = np.array(raw["positive_film"]["tone_curve_1024_to_8bit"], dtype=float)

    inv_std_lut = np.zeros(4096)
    for k in range(4096):
        y255 = k / 4095.0 * 255.0
        first = min(int(np.searchsorted(std_c, y255, side="left")), 1023)
        if std_c[first] == y255:
            last = int(np.searchsorted(std_c, y255, side="right")) - 1
            inv_std_lut[k] = (first + last) / 2.0 / 1023.0
        elif first == 0:
            inv_std_lut[k] = 0.0
        else:
            a, b = std_c[first - 1], std_c[first]
            inv_std_lut[k] = ((first - 1) + (y255 - a) / (b - a)) / 1023.0

    def inv_std_vec(arr: np.ndarray) -> np.ndarray:
        x = np.clip(arr, 0.0, 1.0) * 4095.0
        j = np.minimum(np.floor(x).astype(int), 4094)
        f = x - j
        return inv_std_lut[j] * (1.0 - f) + inv_std_lut[j + 1] * f

    def fwd_pos_vec(arr: np.ndarray) -> np.ndarray:
        x = np.clip(arr, 0.0, 1.0) * 1023.0
        j = np.minimum(np.floor(x).astype(int), 1022)
        f = x - j
        return (pos_c[j] * (1.0 - f) + pos_c[j + 1] * f) / 255.0

    def hue_bank_vec(v: np.ndarray, hset: dict) -> tuple[np.ndarray, np.ndarray]:
        cb = v @ BT601[1]
        cr = v @ BT601[2]
        q = np.zeros(len(v), dtype=int)
        a = np.zeros(len(v))
        b = np.zeros(len(v))
        m0 = (cr >= 0) & (cb >= 0)
        m3 = (cr >= 0) & (cb < 0)
        m1 = (cr < 0) & (cb >= 0)
        m2 = (cr < 0) & (cb < 0)
        q[m0], a[m0], b[m0] = 0, cr[m0], cb[m0]
        q[m3], a[m3], b[m3] = 3, -cb[m3], cr[m3]
        q[m1], a[m1], b[m1] = 1, cb[m1], -cr[m1]
        q[m2], a[m2], b[m2] = 2, -cr[m2], -cb[m2]
        valid = (a + b) > 1e-12
        coord = np.zeros(len(v))
        coord[valid] = q[valid] * 2048.0 + 2048.0 * b[valid] / (a[valid] + b[valid])
        quarter = np.minimum((coord // 2048.0).astype(int), 3)
        hq = np.array(QUADRANT_AT)[quarter]
        x = np.floor(coord - 2048.0 * quarter)
        bounds = np.array(hset["bounds"]).reshape(4, 4)
        sels = np.array(hset["selectors"]).reshape(4, 5)
        b_row = bounds[hq]
        cond = x[:, None] >= b_row
        n = np.where(cond.any(axis=1), np.argmax(cond, axis=1), 4)
        return sels[hq, n], valid

    def apply_gr2_pos_batch(rgb_arr: np.ndarray) -> np.ndarray:
        y_std = inv_std_vec(rgb_arr)
        b0, valid = hue_bank_vec(y_std, std_h)
        x_std = np.einsum("nij,nj->ni", std_banks_inv[b0], y_std)
        x_std = np.where(valid[:, None], x_std, y_std)
        b1, v1 = hue_bank_vec(x_std, std_h)
        diff = valid & v1 & (b1 != b0)
        if np.any(diff):
            cand = np.einsum("nij,nj->ni", std_banks_inv[b1[diff]], y_std[diff])
            b2, v2 = hue_bank_vec(cand, std_h)
            ok = v2 & (b2 == b1[diff])
            x_std[np.where(diff)[0][ok]] = cand[ok]
        x_pos = np.maximum(0.0, x_std @ rel_m.T)
        bp, vp = hue_bank_vec(x_pos, pos_h)
        y_pos = np.einsum("nij,nj->ni", pos_banks[bp], x_pos)
        y_pos = np.maximum(0.0, np.where(vp[:, None], y_pos, x_pos))
        return fwd_pos_vec(y_pos)

    # Fit exposure-neutral (0 EV bias!) tone + color bridge using X-T5 Provia -> GR II Standard!
    neut_f = xt5_prov[18:24].mean(axis=1)[::-1]
    neut_g = gr2_std[18:24].mean(axis=1)[::-1]
    xs = np.concatenate([[0.0], neut_f, [1.0]])
    ys = np.concatenate([[0.0], neut_g, [1.0]])
    ms = pchip_slopes(xs, ys)

    def pchip_eval(arr: np.ndarray) -> np.ndarray:
        a = np.clip(arr, 0.0, 1.0)
        idx = np.clip(np.searchsorted(xs, a, side="right") - 1, 0, len(xs) - 2)
        h = xs[idx + 1] - xs[idx]
        t = (a - xs[idx]) / h
        return np.clip(
            (2 * t ** 3 - 3 * t ** 2 + 1) * ys[idx]
            + (t ** 3 - 2 * t ** 2 + t) * h * ms[idx]
            + (-2 * t ** 3 + 3 * t ** 2) * ys[idx + 1]
            + (t ** 3 - t ** 2) * h * ms[idx + 1],
            0.0,
            1.0,
        )

    f_t = pchip_eval(xt5_prov)
    gray_vals = np.linspace(0.0, 1.0, 11)
    gray_rgb = np.column_stack([gray_vals, gray_vals, gray_vals])
    X_pts = np.vstack([f_t, gray_rgb])
    Y_tgt = np.vstack([gr2_std, gray_rgb])

    M_base = np.zeros((3, 3))
    for r in range(3):
        A = np.column_stack([X_pts[:, 0] - X_pts[:, 2], X_pts[:, 1] - X_pts[:, 2]])
        w = np.linalg.lstsq(A, Y_tgt[:, r] - X_pts[:, 2], rcond=None)[0]
        M_base[r] = [w[0], w[1], 1.0 - w[0] - w[1]]

    resid = Y_tgt - X_pts @ M_base.T
    W_rbf = np.linalg.solve(rbf_kernel(X_pts, X_pts) + LAM * np.eye(len(X_pts)), resid)

    def bridge_fuji_to_gr2pos(rgb_arr: np.ndarray) -> np.ndarray:
        t = pchip_eval(rgb_arr)
        std_est = np.empty_like(t)
        chunk = 50000
        for i in range(0, len(t), chunk):
            sub = t[i : i + chunk]
            chroma = sub.max(axis=1) - sub.min(axis=1)
            taper = np.clip(chroma / 0.04, 0.0, 1.0)[:, None]
            pred = sub @ M_base.T + taper * (rbf_kernel(sub, X_pts) @ W_rbf)
            std_est[i : i + chunk] = np.clip(pred, 0.0, 1.0)
        return apply_gr2_pos_batch(std_est)

    # Validate on BOTH X-T5 (train) AND exposure-matched X100VI (completely UNSEEN camera!)
    gr2_pos = apply_gr2_pos_batch(gr2_std)
    xt5_out = bridge_fuji_to_gr2pos(xt5_prov)
    x100_out = bridge_fuji_to_gr2pos(x100_exp_matched)
    x100_gen = apply_gr2_pos_batch(x100_exp_matched)

    print("=== ZERO-BIAS FUJIFILM X-TRANS 5 (X100VI / X-T5) LUT VALIDATION ===")
    print(f"  On X-T5 Provia:                   mean dE={de76(xt5_out, gr2_pos).mean():.2f}, max={de76(xt5_out, gr2_pos).max():.2f}")
    print(f"  On UNSEEN X100VI Provia (0 EV):   mean dE={de76(x100_out, gr2_pos).mean():.2f}, max={de76(x100_out, gr2_pos).max():.2f}  (vs generic LUT: {de76(x100_gen, gr2_pos).mean():.2f})")

    for size in (33, 65):
        g = np.linspace(0.0, 1.0, size)
        bb, gg, rr = np.meshgrid(g, g, g, indexing="ij")
        grid = np.column_stack([rr.ravel(), gg.ravel(), bb.ravel()])
        out = bridge_fuji_to_gr2pos(grid)
        assert np.all(np.isfinite(out)) and out.min() >= 0.0 and out.max() <= 1.0

        out_path = OUT_DIR / f"fuji-xtrans5-provia-to-gr2-positive-film-{size}.cube"
        header = [
            'TITLE "Fujifilm X-Trans 5 (X100VI / X-T5 Provia) -> Ricoh GR II Positive Film"',
            "# Exposure-neutral (0 EV) calibration from matched DPReview X-T5 Provia & GR II Standard shots",
            "# Cross-validated on Fujifilm X100VI Provia (same X-Trans 5 HR + X-Processor 5 pipeline)",
            "# Chained with exact Ricoh GR II v3.00 firmware Positive Film pipeline (rg2_v003.frm / IQ.bin)",
            f"LUT_3D_SIZE {size}",
            "DOMAIN_MIN 0.0 0.0 0.0",
            "DOMAIN_MAX 1.0 1.0 1.0",
            "",
        ]
        lines = header + [f"{r:.6f} {g_:.6f} {b:.6f}" for r, g_, b in out]
        out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        print(f"Wrote {out_path} ({out_path.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
