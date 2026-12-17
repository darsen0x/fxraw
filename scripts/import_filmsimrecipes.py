#!/usr/bin/env python3
"""
Fetch all public (non-Pro-locked) Fujifilm recipes from https://filmsimrecipes.com/recipes/
via its public WordPress REST API + recipe pages, and merge them into
data/extra_recipes.json and data/recipes.json.

Strictly skips any recipe marked as Pro/locked (`fs-prolock` with class `locked`).
"""
from __future__ import annotations

import concurrent.futures
import html as html_mod
import json
import re
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DATA_DIR = ROOT / "data"
EXTRA_PATH = DATA_DIR / "extra_recipes.json"
RECIPES_PATH = DATA_DIR / "recipes.json"

UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36"

FILM_SIM_MAP = {
    "provia": "provia",
    "provia/standard": "provia",
    "standard": "provia",
    "velvia": "velvia",
    "velvia/vivid": "velvia",
    "astia": "astia",
    "astia/soft": "astia",
    "classic chrome": "classic-chrome",
    "classic negative": "classic-neg",
    "classic neg": "classic-neg",
    "classic neg.": "classic-neg",
    "pro neg. hi": "pro-neg-hi",
    "pro neg hi": "pro-neg-hi",
    "pro neg. std": "pro-neg-std",
    "pro neg std": "pro-neg-std",
    "eterna": "eterna",
    "eterna/cinema": "eterna",
    "eterna bleach bypass": "eterna-bleach-bypass",
    "bleach bypass": "eterna-bleach-bypass",
    "acros": "acros",
    "acros+y": "acros-ye",
    "acros+ye": "acros-ye",
    "acros + ye": "acros-ye",
    "acros yellow": "acros-ye",
    "acros+r": "acros-r",
    "acros + r": "acros-r",
    "acros red": "acros-r",
    "acros+g": "acros-g",
    "acros + g": "acros-g",
    "acros green": "acros-g",
    "monochrome": "monochrome",
    "monochrome+y": "monochrome-ye",
    "monochrome+ye": "monochrome-ye",
    "monochrome+r": "monochrome-r",
    "monochrome+g": "monochrome-g",
    "sepia": "sepia",
    "nostalgic neg": "nostalgic-neg",
    "nostalgic neg.": "nostalgic-neg",
    "nostalgic negative": "nostalgic-neg",
    "reala ace": "reala-ace",
}

WB_MAP = {
    "auto": "auto",
    "auto white priority": "auto-white",
    "auto (white priority)": "auto-white",
    "white priority": "auto-white",
    "auto ambience priority": "auto-ambience",
    "auto (ambience priority)": "auto-ambience",
    "ambience priority": "auto-ambience",
    "daylight": "daylight",
    "daylight/fine": "daylight",
    "fine": "daylight",
    "shade": "shade",
    "incandescent": "incandescent",
    "fluorescent 1": "fluorescent-1",
    "fluorescent 2": "fluorescent-2",
    "fluorescent 3": "fluorescent-3",
    "underwater": "underwater",
}


def fetch_text(url: str) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=25) as resp:
        return resp.read().decode("utf-8", errors="replace")


def slugify(name: str) -> str:
    s = name.lower().strip()
    s = re.sub(r"['’`]+", "", s)
    s = re.sub(r"[^a-z0-9]+", "-", s)
    return s.strip("-")


def list_all_portfolio_items() -> list[dict]:
    items: list[dict] = []
    page = 1
    while True:
        url = f"https://filmsimrecipes.com/wp-json/wp/v2/portfolio?per_page=100&page={page}"
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        with urllib.request.urlopen(req, timeout=25) as resp:
            total_pages = int(resp.headers.get("X-WP-TotalPages", "1"))
            batch = json.loads(resp.read().decode("utf-8"))
        items.extend(batch)
        if page >= total_pages or not batch:
            break
        page += 1
    return items


def strip_tags(s: str) -> str:
    return html_mod.unescape(re.sub(r"<[^>]+>", " ", s)).strip()


def parse_film_sim(raw: str) -> str | None:
    key = re.sub(r"\s+", " ", raw.strip().lower())
    if key in FILM_SIM_MAP:
        return FILM_SIM_MAP[key]
    for k, v in FILM_SIM_MAP.items():
        if k in key:
            return v
    return None


def parse_dr(raw: str) -> int | None:
    m = re.search(r"(100|200|400)", raw)
    return int(m.group(1)) if m else None


def parse_level(raw: str) -> str | None:
    s = raw.strip().lower()
    if "strong" in s:
        return "strong"
    if "weak" in s:
        return "weak"
    if "off" in s or "none" in s:
        return "off"
    return None


def parse_grain(raw: str) -> tuple[str | None, str | None]:
    s = raw.strip().lower()
    level = parse_level(s)
    size = None
    if "large" in s:
        size = "large"
    elif "small" in s:
        size = "small"
    if level == "off":
        size = None
    return level, size


def parse_wb(raw: str) -> tuple[str | None, int | None, int | None, int | None]:
    s = raw.strip()
    r_shift = None
    b_shift = None
    color_temp = None

    # Match patterns like "-3 Red, +2 Blue", "R: +2, B: -4", "+1R -2B"
    mr = re.search(r"([+-]?\d+)\s*(?:red|r\b)", s, re.I)
    if not mr:
        mr = re.search(r"(?:red|r)\s*[:=]?\s*([+-]?\d+)", s, re.I)
    if mr:
        r_shift = max(-9, min(9, int(mr.group(1))))

    mb = re.search(r"([+-]?\d+)\s*(?:blue|b\b)", s, re.I)
    if not mb:
        mb = re.search(r"(?:blue|b)\s*[:=]?\s*([+-]?\d+)", s, re.I)
    if mb:
        b_shift = max(-9, min(9, int(mb.group(1))))

    wb_mode = None
    mk = re.search(r"(\d{4,5})\s*k\b", s, re.I)
    if mk:
        k = int(mk.group(1))
        # Clamp to valid Fujifilm Kelvin range (2500..10000)
        k = max(2500, min(10000, k))
        wb_mode = "temperature"
        color_temp = k
    else:
        sl = s.lower()
        # Check longest keys first (e.g. "auto white priority" before "auto")
        for k in sorted(WB_MAP.keys(), key=len, reverse=True):
            if k in sl:
                wb_mode = WB_MAP[k]
                break

    return wb_mode, color_temp, r_shift, b_shift


def parse_float_clamped(raw: str, lo: float, hi: float) -> float | None:
    m = re.search(r"[+-]?\d+(?:\.\d+)?", raw)
    if not m:
        return None
    v = float(m.group(0))
    v = max(lo, min(hi, v))
    # Snap to nearest 0.5
    v = round(v * 2.0) / 2.0
    return int(v) if v.is_integer() else v


def parse_int_clamped(raw: str, lo: int, hi: int) -> int | None:
    m = re.search(r"[+-]?\d+", raw)
    if not m:
        return None
    return max(lo, min(hi, int(m.group(0))))


def parse_recipe_page(item: dict) -> tuple[str, dict | str]:
    url = item["link"]
    title = html_mod.unescape(item["title"]["rendered"]).strip()
    try:
        page_html = fetch_text(url)
    except Exception as e:
        return ("error", f"{title}: fetch failed ({e})")

    # Strictly respect Pro paywall: skip if fs-prolock has class `locked`
    m_lock = re.search(r'<div[^>]*id=["\']fs-prolock["\'][^>]*>', page_html, re.I)
    if m_lock and "locked" in m_lock.group(0).lower():
        return ("locked", title)

    idx = page_html.find('id="fs-prolock"')
    if idx == -1:
        idx = page_html.find("id='fs-prolock'")
    if idx == -1:
        return ("skipped", f"{title}: no recipe block")

    block = page_html[idx : idx + 6000]

    # Film Simulation
    m_sim = re.search(r'<div class="bv"[^>]*>(.*?)</div>', block, re.S | re.I)
    film_sim = parse_film_sim(strip_tags(m_sim.group(1))) if m_sim else None
    if not film_sim:
        return ("skipped", f"{title}: unrecognized film sim")

    rec: dict = {
        "name": title,
        "slug": slugify(title),
        "film_sim": film_sim,
    }

    # Dynamic Range
    m_dr = re.search(r'<div class="dr"[^>]*>\s*<div class="k"[^>]*>(.*?)</div>', block, re.S | re.I)
    if m_dr:
        dr = parse_dr(strip_tags(m_dr.group(1)))
        if dr is not None:
            rec["dynamic_range"] = dr

    # Spec rows (<dt>...</dt><dd>...</dd>)
    for dt_raw, dd_raw in re.findall(r"<dt[^>]*>(.*?)</dt>\s*<dd[^>]*>(.*?)</dd>", block, re.S | re.I):
        k = strip_tags(dt_raw).lower()
        v = strip_tags(dd_raw)
        if not v:
            continue
        if "grain" in k:
            g, gs = parse_grain(v)
            if g:
                rec["grain"] = g
            if gs:
                rec["grain_size"] = gs
        elif "chrome" in k and "blue" in k:
            lv = parse_level(v)
            if lv:
                rec["chrome_blue"] = lv
        elif "chrome" in k:
            lv = parse_level(v)
            if lv:
                rec["chrome_effect"] = lv
        elif "white balance" in k or k == "wb":
            wb, ct, r, b = parse_wb(v)
            if wb:
                rec["white_balance"] = wb
            if ct is not None:
                rec["wb_temp"] = ct
            if r is not None:
                rec["wb_shift_r"] = r
            if b is not None:
                rec["wb_shift_b"] = b
        elif "iso" in k:
            rec["iso"] = v
        elif "exposure" in k:
            rec["exposure_comp"] = v

    # Adjustments (<div class="ac"><div class="n">...</div><div class="t">...</div></div>)
    for val_raw, lbl_raw in re.findall(
        r'<div class="ac"[^>]*>\s*<div class="n"[^>]*>(.*?)</div>\s*<div class="t"[^>]*>(.*?)</div>',
        block,
        re.S | re.I,
    ):
        lbl = strip_tags(lbl_raw).lower()
        val = strip_tags(val_raw)
        if "highlight" in lbl:
            n = parse_float_clamped(val, -2.0, 4.0)
            if n is not None:
                rec["highlight"] = n
        elif "shadow" in lbl:
            n = parse_float_clamped(val, -2.0, 4.0)
            if n is not None:
                rec["shadow"] = n
        elif "color" in lbl or "colour" in lbl:
            n = parse_int_clamped(val, -4, 4)
            if n is not None:
                rec["color"] = n
        elif "sharp" in lbl:
            n = parse_int_clamped(val, -4, 4)
            if n is not None:
                rec["sharpness"] = n
        elif "noise" in lbl or lbl == "nr":
            n = parse_int_clamped(val, -4, 4)
            if n is not None:
                rec["noise_reduction"] = n
        elif "clarity" in lbl:
            n = parse_int_clamped(val, -5, 5)
            if n is not None:
                rec["clarity"] = n

    # Author if present
    author = None
    m_auth = re.search(r'<div class="mn"[^>]*>(.*?)</div>', page_html[idx : idx + 8000], re.S | re.I)
    if m_auth:
        a = strip_tags(m_auth.group(1))
        if a:
            author = a

    src: dict = {"name": "Fujifilm Simulations", "url": url}
    if author:
        src["author"] = author
    rec["source"] = src

    return ("ok", rec)


def main() -> None:
    print("Listing portfolio items from filmsimrecipes.com...")
    items = list_all_portfolio_items()
    print(f"Found {len(items)} portfolio items. Fetching public recipe pages...")

    ok_recipes: list[dict] = []
    locked_names: list[str] = []
    skipped: list[str] = []
    errors: list[str] = []

    with concurrent.futures.ThreadPoolExecutor(max_workers=6) as ex:
        for status, payload in ex.map(parse_recipe_page, items):
            if status == "ok":
                ok_recipes.append(payload)  # type: ignore[arg-type]
            elif status == "locked":
                locked_names.append(payload)  # type: ignore[arg-type]
            elif status == "skipped":
                skipped.append(payload)  # type: ignore[arg-type]
            else:
                errors.append(payload)  # type: ignore[arg-type]

    print(
        f"Parsed: {len(ok_recipes)} public recipes | {len(locked_names)} Pro-locked (skipped) | "
        f"{len(skipped)} non-recipe/skipped | {len(errors)} errors"
    )
    if errors:
        for e in errors[:5]:
            print("  ERR:", e)

    # Load existing extra_recipes.json & recipes.json
    extra = json.loads(EXTRA_PATH.read_text(encoding="utf-8"))
    all_recs = json.loads(RECIPES_PATH.read_text(encoding="utf-8"))

    existing_urls = {
        (r.get("source") or {}).get("url", "").rstrip("/")
        for r in extra
        if (r.get("source") or {}).get("url")
    }
    existing_slugs = {r["slug"] for r in all_recs} | {r["slug"] for r in extra}

    added = 0
    for rec in sorted(ok_recipes, key=lambda r: r["slug"]):
        url_norm = rec["source"]["url"].rstrip("/")
        if url_norm in existing_urls:
            continue
        slug = rec["slug"]
        if slug in existing_slugs:
            # Disambiguate cleanly if Fuji X Weekly already uses this slug
            candidate = f"{slug}-fsr"
            n = 2
            while candidate in existing_slugs:
                candidate = f"{slug}-fsr-{n}"
                n += 1
            rec["slug"] = candidate
        existing_urls.add(url_norm)
        existing_slugs.add(rec["slug"])
        extra.append(rec)
        all_recs.append(rec)
        added += 1

    all_recs.sort(key=lambda r: r["slug"])

    EXTRA_PATH.write_text(json.dumps(extra, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    RECIPES_PATH.write_text(json.dumps(all_recs, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Added {added} new recipes! Total in recipes.json: {len(all_recs)}")


if __name__ == "__main__":
    main()
