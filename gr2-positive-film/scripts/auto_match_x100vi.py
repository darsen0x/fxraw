#!/usr/bin/env python3
"""
Fast, zero-dependency, resumable ColorChecker-guided hardware recipe optimizer
for Fujifilm X100VI -> Ricoh GR II Positive Film using `fxraw convert`.

Requirements:
  - macOS (`sips` built-in) + Python 3 (stdlib only, zero pip installs!)
  - `fxraw` binary (in PATH or ./target/release/fxraw)
  - Fujifilm X100VI connected via USB-C in "USB RAW CONV. / BACKUP RESTORE" mode

Usage (from repo root):
  python3 gr2-positive-film/scripts/auto_match_x100vi.py
  python3 gr2-positive-film/scripts/auto_match_x100vi.py --sudo
  python3 gr2-positive-film/scripts/auto_match_x100vi.py --sims classic-chrome,reala-ace
"""
from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA_DIR = ROOT / "gr2-positive-film" / "data"
MATCH_DIR = ROOT / "gr2-positive-film" / "match"
TARGET_PATH = DATA_DIR / "gr2_positive_target_24.json"
DEFAULT_RAF = MATCH_DIR / "x100vi.raf"
CACHE_PATH = MATCH_DIR / "auto_match_cache.json"

STUDIO_EV_OFFSET_THIRDS = 1  # DPReview X100VI studio shot is ~-0.38 EV (~1/3 stop darker than GR II)
DEFAULT_SIMS = [
    "classic-chrome",
    "reala-ace",
    "pro-neg-hi",
    "pro-neg-std",
    "provia",
    "astia",
]

# ---------------------------------------------------------------------------
# Pure-Python sRGB -> CIE Lab -> CIEDE2000 (zero numpy/PIL dependencies!)
# ---------------------------------------------------------------------------

def srgb_to_lin(c: float) -> float:
    c = max(0.0, min(1.0, c))
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def lin_to_srgb(c: float) -> float:
    c = max(0.0, min(1.0, c))
    return 12.92 * c if c <= 0.0031308 else 1.055 * (c ** (1.0 / 2.4)) - 0.055


def rgb255_to_lab(rgb: list[float]) -> tuple[float, float, float]:
    r, g, b = srgb_to_lin(rgb[0] / 255.0), srgb_to_lin(rgb[1] / 255.0), srgb_to_lin(rgb[2] / 255.0)
    x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047
    y = (0.2126729 * r + 0.7151522 * g + 0.0721750 * b) / 1.00000
    z = (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) / 1.08883
    e = (6.0 / 29.0) ** 3
    k = 3.0 * (6.0 / 29.0) ** 2
    fx = x ** (1.0 / 3.0) if x > e else x / k + 4.0 / 29.0
    fy = y ** (1.0 / 3.0) if y > e else y / k + 4.0 / 29.0
    fz = z ** (1.0 / 3.0) if z > e else z / k + 4.0 / 29.0
    return (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))


def ciede2000(lab1: tuple[float, float, float], lab2: tuple[float, float, float]) -> float:
    L1, a1, b1 = lab1
    L2, a2, b2 = lab2
    C1, C2 = math.hypot(a1, b1), math.hypot(a2, b2)
    Cbar = 0.5 * (C1 + C2)
    Cbar7 = Cbar ** 7
    G = 0.5 * (1.0 - math.sqrt(Cbar7 / (Cbar7 + 25.0 ** 7)))
    a1p, a2p = (1.0 + G) * a1, (1.0 + G) * a2
    C1p, C2p = math.hypot(a1p, b1), math.hypot(a2p, b2)
    h1p = (math.degrees(math.atan2(b1, a1p)) % 360.0) if C1p > 1e-12 else 0.0
    h2p = (math.degrees(math.atan2(b2, a2p)) % 360.0) if C2p > 1e-12 else 0.0
    dLp = L2 - L1
    dCp = C2p - C1p
    if C1p * C2p <= 1e-12:
        dhp = 0.0
    else:
        dhp = h2p - h1p
        if dhp > 180.0:
            dhp -= 360.0
        elif dhp < -180.0:
            dhp += 360.0
    dHp = 2.0 * math.sqrt(C1p * C2p) * math.sin(math.radians(dhp / 2.0))
    Lbarp = 0.5 * (L1 + L2)
    Cbarp = 0.5 * (C1p + C2p)
    if C1p * C2p <= 1e-12:
        hbarp = h1p + h2p
    elif abs(h1p - h2p) <= 180.0:
        hbarp = 0.5 * (h1p + h2p)
    elif h1p + h2p < 360.0:
        hbarp = 0.5 * (h1p + h2p + 360.0)
    else:
        hbarp = 0.5 * (h1p + h2p - 360.0)
    T = (
        1.0
        - 0.17 * math.cos(math.radians(hbarp - 30.0))
        + 0.24 * math.cos(math.radians(2.0 * hbarp))
        + 0.32 * math.cos(math.radians(3.0 * hbarp + 6.0))
        - 0.20 * math.cos(math.radians(4.0 * hbarp - 63.0))
    )
    L50 = (Lbarp - 50.0) ** 2
    SL = 1.0 + 0.015 * L50 / math.sqrt(20.0 + L50)
    SC = 1.0 + 0.045 * Cbarp
    SH = 1.0 + 0.015 * Cbarp * T
    Cbarp7 = Cbarp ** 7
    RC = 2.0 * math.sqrt(Cbarp7 / (Cbarp7 + 25.0 ** 7))
    dtheta = 30.0 * math.exp(-(((hbarp - 275.0) / 25.0) ** 2))
    RT = -math.sin(math.radians(2.0 * dtheta)) * RC
    return math.sqrt(
        (dLp / SL) ** 2
        + (dCp / SC) ** 2
        + (dHp / SH) ** 2
        + RT * (dCp / SC) * (dHp / SH)
    )


# ---------------------------------------------------------------------------
# Pure-Python ColorChecker 24-patch sampler via macOS `sips`
# ---------------------------------------------------------------------------

# Exact normalized ColorChecker patch boxes for DPReview's x100vi.raf (immune to
# shadow=-2 / extreme brightness where black grid borders brighten above threshold).
X100VI_CC_COLS = [
    (0.4075, 0.4363),
    (0.4387, 0.4675),
    (0.4700, 0.4981),
    (0.5012, 0.5294),
    (0.5325, 0.5606),
    (0.5631, 0.5919),
]
X100VI_CC_ROWS = [
    (0.1323, 0.1735),
    (0.1782, 0.2205),
    (0.2233, 0.2664),
    (0.2702, 0.3114),
]


def sample_colorchecker_24(jpg_path: Path, use_fixed_x100vi: bool = True) -> list[list[float]]:
    with tempfile.NamedTemporaryFile(suffix=".bmp", delete=False) as tf:
        bmp_path = Path(tf.name)
    try:
        subprocess.run(
            ["sips", "-Z", "1600", "-s", "format", "bmp", str(jpg_path), "--out", str(bmp_path)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        data = bmp_path.read_bytes()
    finally:
        bmp_path.unlink(missing_ok=True)

    off = struct.unpack_from("<I", data, 10)[0]
    w, h_raw = struct.unpack_from("<ii", data, 18)
    bpp = struct.unpack_from("<H", data, 28)[0]
    top_down = h_raw < 0
    h = abs(h_raw)
    ch = bpp // 8
    stride = (w * ch + 3) & ~3

    def sample_boxes(row_boxes: list[tuple[int, int]], col_boxes: list[tuple[int, int]]) -> list[list[float]]:
        patches: list[list[float]] = []
        for ry0, ry1 in row_boxes:
            my = max(2, (ry1 - ry0) // 4)
            for cx0, cx1 in col_boxes:
                mx = max(2, (cx1 - cx0) // 4)
                sr = sg = sb = cnt = 0
                for img_y in range(ry0 + my, ry1 - my):
                    bmp_y = img_y if top_down else (h - 1 - img_y)
                    row_base = off + bmp_y * stride
                    for img_x in range(cx0 + mx, cx1 - mx):
                        p = row_base + img_x * ch
                        sb += data[p]
                        sg += data[p + 1]
                        sr += data[p + 2]
                        cnt += 1
                patches.append([sr / cnt, sg / cnt, sb / cnt])
        return patches

    if use_fixed_x100vi:
        r_boxes = [(int(round(a * h)), int(round(b * h))) for a, b in X100VI_CC_ROWS]
        c_boxes = [(int(round(a * w)), int(round(b * w))) for a, b in X100VI_CC_COLS]
        return sample_boxes(r_boxes, c_boxes)

    # Adaptive fallback for non-X100VI images (e.g. dry-run on GR II photo)
    x0, x1 = int(0.395 * w), int(0.605 * w)
    y0, y1 = int(0.115 * h), int(0.335 * h)
    cw, ch_h = x1 - x0, y1 - y0
    lumas = []
    for ry in range(0, ch_h, 2):
        img_y = y0 + ry
        bmp_y = img_y if top_down else (h - 1 - img_y)
        row_base = off + bmp_y * stride + x0 * ch
        for rx in range(0, cw, 2):
            p = row_base + rx * ch
            lumas.append(data[p] + data[p + 1] + data[p + 2])
    lumas.sort()
    # Black border is around the 15th percentile; threshold safely above it
    luma_thresh = lumas[int(len(lumas) * 0.25)] + 45

    col_hits = [0] * cw
    row_hits = [0] * ch_h
    for ry in range(ch_h):
        img_y = y0 + ry
        bmp_y = img_y if top_down else (h - 1 - img_y)
        row_base = off + bmp_y * stride + x0 * ch
        rh = 0
        for rx in range(cw):
            p = row_base + rx * ch
            b, g, r = data[p], data[p + 1], data[p + 2]
            mx = r if r >= g and r >= b else (g if g >= b else b)
            mn = r if r <= g and r <= b else (g if g <= b else b)
            if (r + g + b) > luma_thresh or (mx - mn) > 25:
                col_hits[rx] += 1
                rh += 1
        row_hits[ry] = rh

    def find_runs(hits: list[int], total: int, thresh: float, min_len: int) -> list[tuple[int, int]]:
        runs: list[tuple[int, int]] = []
        in_run = False
        start = 0
        lim = total * thresh
        for i, v in enumerate(hits):
            if v > lim and not in_run:
                in_run, start = True, i
            elif v <= lim and in_run:
                in_run = False
                if i - start >= min_len:
                    runs.append((start, i))
        if in_run and len(hits) - start >= min_len:
            runs.append((start, len(hits)))
        return runs

    c_runs = find_runs(col_hits, ch_h, 0.15, max(8, int(0.015 * w)))
    r_runs = find_runs(row_hits, cw, 0.15, max(8, int(0.020 * h)))
    if len(c_runs) != 6 or len(r_runs) != 4:
        raise RuntimeError(
            f"ColorChecker detection failed on {jpg_path.name}: found {len(c_runs)}x{len(r_runs)} grid"
        )
    return sample_boxes([(y0 + a, y0 + b) for a, b in r_runs], [(x0 + a, x0 + b) for a, b in c_runs])


def evaluate_patches(patches: list[list[float]], target_rgb: list[list[float]]) -> dict:
    labs_p = [rgb255_to_lab(c) for c in patches]
    labs_t = [rgb255_to_lab(c) for c in target_rgb]
    d00 = [ciede2000(a, b) for a, b in zip(labs_p, labs_t)]
    mean_all = sum(d00) / len(d00)
    mean_color = sum(d00[:18]) / 18.0
    mean_neut = sum(d00[18:]) / 6.0

    # Signed neutral biases (render - target)
    dL_hi = ((labs_p[18][0] - labs_t[18][0]) + (labs_p[19][0] - labs_t[19][0])) / 2.0
    dL_mid = ((labs_p[20][0] - labs_t[20][0]) + (labs_p[21][0] - labs_t[21][0])) / 2.0
    dL_lo = ((labs_p[22][0] - labs_t[22][0]) + (labs_p[23][0] - labs_t[23][0])) / 2.0
    da_neut = sum(labs_p[i][1] - labs_t[i][1] for i in range(18, 24)) / 6.0
    db_neut = sum(labs_p[i][2] - labs_t[i][2] for i in range(18, 24)) / 6.0

    # Exposure-invariant score (best analytical EV shift in [-0.67, +0.67]) for Stage 1 film sim ranking
    best_inv = mean_all
    best_ev_shift = 0.0
    for step in range(-8, 9):
        ev = step / 12.0
        gain = 2.0 ** ev
        shifted = [
            [lin_to_srgb(srgb_to_lin(c / 255.0) * gain) * 255.0 for c in row]
            for row in patches
        ]
        s_labs = [rgb255_to_lab(c) for c in shifted]
        score = sum(ciede2000(a, b) for a, b in zip(s_labs, labs_t)) / 24.0
        if score < best_inv:
            best_inv = score
            best_ev_shift = ev

    return {
        "dE2000": round(mean_all, 3),
        "dE2000_color": round(mean_color, 3),
        "dE2000_neutral": round(mean_neut, 3),
        "dE2000_max": round(max(d00), 3),
        "dE2000_exp_inv": round(best_inv, 3),
        "best_ev_shift": round(best_ev_shift, 3),
        "dL_hi": round(dL_hi, 2),
        "dL_mid": round(dL_mid, 2),
        "dL_lo": round(dL_lo, 2),
        "da_neut": round(da_neut, 2),
        "db_neut": round(db_neut, 2),
        "per_patch_dE00": [round(v, 2) for v in d00],
        "patches_rgb": [[round(c, 2) for c in row] for row in patches],
    }


# ---------------------------------------------------------------------------
# Camera runner via `fxraw convert` (resumable cache + retry + cool-down)
# ---------------------------------------------------------------------------

def thirds_to_str(t: int) -> str:
    if t == 0:
        return "0"
    sign = "+" if t > 0 else "-"
    a = abs(t)
    whole, rem = divmod(a, 3)
    if rem == 0:
        return f"{sign}{whole}"
    if whole == 0:
        return f"{sign}{rem}/3"
    return f"{sign}{whole} {rem}/3"


def thirds_to_cli_ev(t: int) -> str:
    # fxraw accepts decimal shorthand like +0.3, +0.7, +1, -0.3, etc.
    mapping = {0: "0", 1: "3", 2: "7"}
    if t == 0:
        return "0"
    sign = "+" if t > 0 else "-"
    a = abs(t)
    whole, rem = divmod(a, 3)
    if rem == 0:
        return f"{sign}{whole}"
    return f"{sign}{whole}.{mapping[rem]}"


def params_key(p: dict) -> str:
    return (
        f"{p['film_sim']}|ev={p['ev_thirds']}|H={p['highlight']:.1f}|S={p['shadow']:.1f}"
        f"|C={p['color']}|CE={p['chrome_effect']}|CB={p['chrome_blue']}"
        f"|R={p['wb_shift_r']}|B={p['wb_shift_b']}"
    )


def format_params(p: dict) -> str:
    return (
        f"{p['film_sim']:<14} ev={thirds_to_str(p['ev_thirds']):>5} "
        f"H={p['highlight']:+4.1f} S={p['shadow']:+4.1f} C={p['color']:+2d} "
        f"CE={p['chrome_effect']:<6} CB={p['chrome_blue']:<6} "
        f"WB=R{p['wb_shift_r']:+d},B{p['wb_shift_b']:+d}"
    )


class HardwareEvaluator:
    def __init__(
        self,
        fxraw_bin: str,
        raf_path: Path,
        target_rgb: list[list[float]],
        use_sudo: bool,
        cooldown: float,
        cache_path: Path,
        best_jpg_path: Path,
    ):
        self.fxraw_bin = fxraw_bin
        self.raf_path = raf_path
        self.target_rgb = target_rgb
        self.use_sudo = use_sudo
        self.cooldown = cooldown
        self.cache_path = cache_path
        self.best_jpg_path = best_jpg_path
        self.cache: dict[str, dict] = {}
        if cache_path.exists():
            try:
                self.cache = json.loads(cache_path.read_text(encoding="utf-8"))
                print(f"Loaded {len(self.cache)} cached renders from {cache_path.name}")
            except Exception:
                self.cache = {}
        self.render_count = 0
        self.best_score = float("inf")
        self.best_params: dict | None = None
        self.best_metrics: dict | None = None
        # Seed best from cache
        for entry in self.cache.values():
            if entry["metrics"]["dE2000"] < self.best_score:
                self.best_score = entry["metrics"]["dE2000"]
                self.best_params = dict(entry["params"])
                self.best_metrics = entry["metrics"]

    def save_cache(self) -> None:
        self.cache_path.write_text(json.dumps(self.cache, indent=2) + "\n", encoding="utf-8")

    def eval(self, p: dict) -> dict:
        key = params_key(p)
        if key in self.cache:
            m = self.cache[key]["metrics"]
            print(f"  [cache] {format_params(p)} -> dE00={m['dE2000']:5.2f} (col={m['dE2000_color']:4.2f}, neut={m['dE2000_neutral']:4.2f})")
            if m["dE2000"] < self.best_score:
                self.best_score = m["dE2000"]
                self.best_params = dict(p)
                self.best_metrics = m
            return m

        recipe = {
            "name": "GR2 Auto Probe",
            "slug": "gr2-auto-probe",
            "film_sim": p["film_sim"],
            "dynamic_range": 100,
            "highlight": p["highlight"],
            "shadow": p["shadow"],
            "color": p["color"],
            "noise_reduction": -4,
            "sharpness": 1,
            "clarity": 0,
            "grain": "off",
            "chrome_effect": p["chrome_effect"],
            "chrome_blue": p["chrome_blue"],
            "wb_shift_r": p["wb_shift_r"],
            "wb_shift_b": p["wb_shift_b"],
        }

        with tempfile.TemporaryDirectory(prefix="fxraw_auto_") as td:
            td_path = Path(td)
            rec_file = td_path / "probe.json"
            out_jpg = td_path / "render.jpg"
            rec_file.write_text(json.dumps([recipe], indent=2), encoding="utf-8")

            cmd = []
            if self.use_sudo:
                cmd.extend(["sudo", "env", f"FXRAW_MY_RECIPES={rec_file}"])
            cmd.extend([
                self.fxraw_bin,
                "convert",
                str(self.raf_path),
                "-r", "gr2-auto-probe",
                "-e", thirds_to_cli_ev(p["ev_thirds"]),
                "-o", str(out_jpg),
            ])
            env = os.environ.copy()
            env["FXRAW_MY_RECIPES"] = str(rec_file)

            last_err = ""
            for attempt in range(1, 4):
                if self.render_count > 0 and self.cooldown > 0:
                    time.sleep(self.cooldown)
                self.render_count += 1
                proc = subprocess.run(
                    cmd,
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                if proc.returncode == 0 and out_jpg.exists() and out_jpg.stat().st_size > 10000:
                    break
                last_err = (proc.stderr or proc.stdout).strip().splitlines()[-1:] or ["unknown error"]
                print(f"    ! Camera attempt {attempt}/3 failed ({last_err[0]}), retrying in {attempt * 2}s...")
                time.sleep(attempt * 2)
            else:
                raise RuntimeError(f"fxraw convert failed after 3 retries: {last_err}")

            patches = sample_colorchecker_24(out_jpg)
            m = evaluate_patches(patches, self.target_rgb)

            is_best = m["dE2000"] < self.best_score
            if is_best:
                self.best_score = m["dE2000"]
                self.best_params = dict(p)
                self.best_metrics = m
                shutil.copy2(out_jpg, self.best_jpg_path)

            star = "  ★ NEW BEST!" if is_best else ""
            print(
                f"  [#{self.render_count:02d}]  {format_params(p)} -> "
                f"dE00={m['dE2000']:5.2f} (col={m['dE2000_color']:4.2f}, neut={m['dE2000_neutral']:4.2f}, "
                f"dL={m['dL_mid']:+5.1f}){star}"
            )

            self.cache[key] = {"params": dict(p), "metrics": m}
            self.save_cache()
            return m


def optimize(ev: HardwareEvaluator, sims: list[str]) -> tuple[dict, dict]:
    # -----------------------------------------------------------------------
    # Stage 1: Film Simulation shootout (neutral baseline at studio +2/3 EV)
    # -----------------------------------------------------------------------
    print("\n=== STAGE 1: Film Simulation Shootout ===")
    sim_scores: list[tuple[float, str, dict]] = []
    for sim in sims:
        p = {
            "film_sim": sim,
            "ev_thirds": 2,  # +2/3 EV on studio shot ~= +1/3 EV real world
            "highlight": -1.5,
            "shadow": -0.5 if sim in ("classic-chrome", "classic-neg") else 0.5,
            "color": 1 if sim == "classic-chrome" else 0,
            "chrome_effect": "weak",
            "chrome_blue": "weak",
            "wb_shift_r": 1,
            "wb_shift_b": 1,
        }
        m = ev.eval(p)
        sim_scores.append((m["dE2000_exp_inv"], sim, p))

    sim_scores.sort(key=lambda x: x[0])
    print("\nFilm Simulation ranking (exposure-invariant dE2000):")
    for rank, (sc, sim, _) in enumerate(sim_scores, 1):
        print(f"  {rank}. {sim:<16} exp-inv dE2000 = {sc:.2f}")

    # Take the winning film simulation (and if 2nd is within 0.6 dE2000, keep best overall)
    best_sim = sim_scores[0][1]
    cur = dict(sim_scores[0][2])
    cur_m = ev.eval(cur)

    # Helper to test candidates along one knob and keep strictly better
    def tune_knob(knob: str, candidates: list, label: str) -> None:
        nonlocal cur, cur_m
        print(f"\n--- Tuning {label} (current {knob}={cur[knob]}, dE00={cur_m['dE2000']:.2f}) ---")
        best_val = cur[knob]
        best_m = cur_m
        for val in candidates:
            if val == cur[knob]:
                continue
            cand = dict(cur)
            cand[knob] = val
            m = ev.eval(cand)
            if m["dE2000"] < best_m["dE2000"] - 0.01:
                best_val = val
                best_m = m
        cur[knob] = best_val
        cur_m = best_m

    # -----------------------------------------------------------------------
    # Stage 2: Exposure + Highlight + Shadow
    # -----------------------------------------------------------------------
    print(f"\n=== STAGE 2: Tone Curve & Exposure on `{best_sim}` ===")
    # Jump near optimal EV first
    suggested_ev = max(0, min(4, cur["ev_thirds"] + round(cur_m["best_ev_shift"] * 3.0)))
    ev_cands = sorted({max(0, min(4, suggested_ev + d)) for d in (-1, 0, 1)})
    tune_knob("ev_thirds", ev_cands, "Exposure (studio thirds)")
    tune_knob("highlight", [-2.0, -1.5, -1.0, -0.5, 0.0], "Highlight")
    tune_knob("shadow", [-2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5], "Shadow")

    # -----------------------------------------------------------------------
    # Stage 3: Color + Color Chrome Effect + Color Chrome FX Blue
    # -----------------------------------------------------------------------
    print(f"\n=== STAGE 3: Color & Chrome Effects on `{best_sim}` ===")
    tune_knob("color", [-2, -1, 0, 1, 2, 3, 4], "Color")
    tune_knob("chrome_effect", ["off", "weak", "strong"], "Color Chrome Effect")
    tune_knob("chrome_blue", ["off", "weak", "strong"], "Color Chrome FX Blue")

    # -----------------------------------------------------------------------
    # Stage 4: White Balance Shift (R / B) guided by neutral da / db
    # -----------------------------------------------------------------------
    print(f"\n=== STAGE 4: White Balance Shift (R / B) ===")
    # Positive da means too magenta -> lower R or B; positive db means too yellow -> raise B
    r_cands = [cur["wb_shift_r"] + d for d in (-2, -1, 1, 2) if -9 <= cur["wb_shift_r"] + d <= 9]
    b_cands = [cur["wb_shift_b"] + d for d in (-2, -1, 1, 2) if -9 <= cur["wb_shift_b"] + d <= 9]
    tune_knob("wb_shift_r", r_cands, "WB Shift R")
    tune_knob("wb_shift_b", b_cands, "WB Shift B")

    # -----------------------------------------------------------------------
    # Stage 5: Local ±1 / ±0.5 polish pass until convergence
    # -----------------------------------------------------------------------
    print(f"\n=== STAGE 5: Local Polish Pass ===")
    improved = True
    rounds = 0
    while improved and rounds < 2:
        improved = False
        rounds += 1
        before = cur_m["dE2000"]
        tune_knob("ev_thirds", [v for v in (cur["ev_thirds"] - 1, cur["ev_thirds"] + 1) if -2 <= v <= 5], "Polish EV")
        tune_knob("highlight", [v for v in (cur["highlight"] - 0.5, cur["highlight"] + 0.5) if -2.0 <= v <= 4.0], "Polish Highlight")
        tune_knob("shadow", [v for v in (cur["shadow"] - 0.5, cur["shadow"] + 0.5) if -2.0 <= v <= 4.0], "Polish Shadow")
        tune_knob("color", [v for v in (cur["color"] - 1, cur["color"] + 1) if -4 <= v <= 4], "Polish Color")
        tune_knob("wb_shift_r", [v for v in (cur["wb_shift_r"] - 1, cur["wb_shift_r"] + 1) if -9 <= v <= 9], "Polish WB-R")
        tune_knob("wb_shift_b", [v for v in (cur["wb_shift_b"] - 1, cur["wb_shift_b"] + 1) if -9 <= v <= 9], "Polish WB-B")
        if cur_m["dE2000"] < before - 0.02:
            improved = True

    return cur, cur_m


def write_outputs(best_p: dict, best_m: dict, target_data: dict) -> None:
    real_ev_thirds = best_p["ev_thirds"] - STUDIO_EV_OFFSET_THIRDS
    real_ev_str = thirds_to_str(real_ev_thirds)

    recipe_out = {
        "name": "Ricoh GR II Positive Film (X100VI Matched)",
        "slug": "ricoh-gr2-positive-film-matched",
        "film_sim": best_p["film_sim"],
        "dynamic_range": 100,
        "highlight": best_p["highlight"],
        "shadow": best_p["shadow"],
        "color": best_p["color"],
        "noise_reduction": -4,
        "sharpness": 1,
        "clarity": 0,
        "grain": "off",
        "chrome_effect": best_p["chrome_effect"],
        "chrome_blue": best_p["chrome_blue"],
        "white_balance": "auto",
        "wb_shift_r": best_p["wb_shift_r"],
        "wb_shift_b": best_p["wb_shift_b"],
        "exposure_comp": real_ev_str,
        "source": {
            "name": f"Hardware-matched on Fujifilm X100VI vs GR II v3.00 firmware (dE2000={best_m['dE2000']:.2f})"
        },
    }
    best_json = MATCH_DIR / "best_recipe.json"
    best_json.write_text(json.dumps(recipe_out, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    # Markdown report
    lines = [
        "# Ricoh GR II Positive Film — X100VI Hardware Match Report",
        "",
        f"- **Mean CIEDE2000 (24 ColorChecker patches):** `{best_m['dE2000']:.2f}` "
        f"(color `{best_m['dE2000_color']:.2f}`, neutral `{best_m['dE2000_neutral']:.2f}`, max `{best_m['dE2000_max']:.2f}`)",
        f"- **Studio EV used on `x100vi.raf`:** `{thirds_to_str(best_p['ev_thirds'])}` "
        f"→ **Real-world X100VI Exposure Comp:** **`{real_ev_str}`**",
        "",
        "## Best In-Camera X100VI Recipe",
        f"- **Film Simulation:** `{best_p['film_sim']}`",
        f"- **Highlight:** `{best_p['highlight']:+.1f}`",
        f"- **Shadow:** `{best_p['shadow']:+.1f}`",
        f"- **Color:** `{best_p['color']:+d}`",
        f"- **Color Chrome Effect:** `{best_p['chrome_effect']}`",
        f"- **Color Chrome FX Blue:** `{best_p['chrome_blue']}`",
        f"- **WB Shift:** `R: {best_p['wb_shift_r']:+d}, B: {best_p['wb_shift_b']:+d}`",
        f"- **Exposure Compensation (real-world):** `{real_ev_str}`",
        "",
        "## Per-Patch Breakdown",
        "| Patch | GR II Pos RGB | X100VI Match RGB | dE2000 |",
        "|---|---|---|---:|",
    ]
    for nm, tgt, got, de in zip(
        target_data["names"],
        target_data["target_rgb"],
        best_m["patches_rgb"],
        best_m["per_patch_dE00"],
    ):
        t_s = [round(v) for v in tgt]
        g_s = [round(v) for v in got]
        lines.append(f"| {nm} | `{t_s}` | `{g_s}` | `{de:.2f}` |")

    report_path = MATCH_DIR / "auto_match_report.md"
    report_path.write_text("\n".join(lines) + "\n", encoding="utf-8")

    print("\n" + "=" * 72)
    print(f"DONE! Best dE2000 = {best_m['dE2000']:.2f} (color={best_m['dE2000_color']:.2f}, neutral={best_m['dE2000_neutral']:.2f})")
    print(f"  Recipe JSON: {best_json}")
    print(f"  Best JPEG:   {MATCH_DIR / 'best_render.jpg'}")
    print(f"  Report:      {report_path}")
    print("=" * 72)


def find_fxraw(explicit: str | None) -> str:
    if explicit:
        return explicit
    local_rel = ROOT / "target" / "release" / "fxraw"
    if local_rel.exists():
        return str(local_rel)
    found = shutil.which("fxraw")
    if found:
        return found
    sys.exit("Error: `fxraw` binary not found. Pass --fxraw /path/to/fxraw or run `mise run build`.")


def main() -> None:
    parser = argparse.ArgumentParser(description="Auto-match X100VI recipe to Ricoh GR II Positive Film")
    parser.add_argument("--raf", type=Path, default=DEFAULT_RAF, help="Path to X100VI studio .raf")
    parser.add_argument("--fxraw", default=None, help="Path to fxraw binary")
    parser.add_argument("--sudo", action="store_true", help="Run fxraw via sudo")
    parser.add_argument("--cooldown", type=float, default=1.0, help="Seconds to wait between USB renders (default: 1.0)")
    parser.add_argument("--sims", default=",".join(DEFAULT_SIMS), help="Comma-separated film simulations to test")
    parser.add_argument("--reset-cache", action="store_true", help="Ignore previous cached renders")
    parser.add_argument("--dry-run-image", type=Path, default=None, help="Score an existing JPEG without touching the camera")
    args = parser.parse_args()

    target_data = json.loads(TARGET_PATH.read_text(encoding="utf-8"))
    target_rgb = target_data["target_rgb"]

    if args.dry_run_image:
        patches = sample_colorchecker_24(args.dry_run_image, use_fixed_x100vi=False)
        m = evaluate_patches(patches, target_rgb)
        print(f"Dry-run on {args.dry_run_image.name}:")
        print(f"  dE2000 = {m['dE2000']:.2f} (color={m['dE2000_color']:.2f}, neutral={m['dE2000_neutral']:.2f}, max={m['dE2000_max']:.2f})")
        print(f"  exp-invariant dE2000 = {m['dE2000_exp_inv']:.2f} at {m['best_ev_shift']:+.2f} EV")
        print(f"  Neutral bias: dL_hi={m['dL_hi']:+.1f}, dL_mid={m['dL_mid']:+.1f}, dL_lo={m['dL_lo']:+.1f}, da={m['da_neut']:+.2f}, db={m['db_neut']:+.2f}")
        return

    if args.reset_cache and CACHE_PATH.exists():
        CACHE_PATH.unlink()

    fxraw_bin = find_fxraw(args.fxraw)
    if not args.raf.exists():
        sys.exit(f"Error: RAF file not found: {args.raf}")

    sims = [s.strip() for s in args.sims.split(",") if s.strip()]
    ev = HardwareEvaluator(
        fxraw_bin=fxraw_bin,
        raf_path=args.raf,
        target_rgb=target_rgb,
        use_sudo=args.sudo,
        cooldown=args.cooldown,
        cache_path=CACHE_PATH,
        best_jpg_path=MATCH_DIR / "best_render.jpg",
    )
    best_p, best_m = optimize(ev, sims)
    write_outputs(best_p, best_m, target_data)


if __name__ == "__main__":
    main()
