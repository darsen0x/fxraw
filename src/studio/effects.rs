//! Analog film post-processing pipeline for `fxraw studio`.
//!
//! Every effect is deterministic and resolution-independent so the fast live
//! proxy (~1400 px) matches the full-resolution export pixel-for-pixel in look.

use crate::lut::Lut3D;
use image::{Rgb, RgbImage};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioParams {
    // 0. Geometry
    /// Clockwise rotation in degrees: 0, 90, 180, or 270
    pub rotation: u16,
    /// Optional center crop before borders: "" (none) | "4:5" | "1:1"
    pub crop_aspect: String,
    /// Crop slide offset along the cropped axis: -100.0 ..= 100.0 (0 = centered)
    pub crop_offset: f32,

    // 1. LUT
    pub lut_id: Option<String>,
    /// 0.0 ..= 100.0
    pub lut_strength: f32,

    // 2. Tone & Optics
    /// -40.0 ..= 40.0
    pub contrast: f32,
    /// 0.0 ..= 100.0 (matte / lifted blacks)
    pub fade: f32,
    /// -40.0 ..= 40.0 (cool <-> warm)
    pub warmth: f32,
    /// -40.0 ..= 40.0 (green <-> magenta)
    pub tint: f32,
    /// -100.0 ..= 60.0
    pub saturation: f32,
    /// 0.0 ..= 100.0 (reddish-orange highlight glow)
    pub halation: f32,
    /// 0.0 ..= 100.0
    pub vignette: f32,

    // 3. Organic Film Grain
    /// 0.0 ..= 100.0
    pub grain_amount: f32,
    /// 0.5 ..= 3.0 (relative grain clump size)
    pub grain_size: f32,
    /// 0.0 ..= 100.0 (0 = monochrome silver, 100 = color dye clouds)
    pub grain_chroma: f32,
    pub grain_seed: u32,

    // 4. Irregular Film Scan Gate (crisp 35mm Noritsu/Frontier black sliver border)
    pub gate_enabled: bool,
    /// "lab" (asymmetric 35mm scan) | "partial" (only 2-3 sides / tapered slivers) | "full" (all 4 sides crisp)
    pub gate_style: String,
    /// 0.1 ..= 2.0 (% of short edge; 0.35-0.55 is authentic 35mm lab hairline)
    pub gate_thickness: f32,
    /// 0.0 ..= 100.0 (asymmetry, taper & partial slivers between sides)
    pub gate_roughness: f32,
    /// 0.0 ..= 100.0 (micro-steps & fine edge imperfections)
    pub gate_flecks: f32,
    /// 0.0 ..= 100.0 (optical edge softness; 0-20 is crisp scanner look)
    pub gate_softness: f32,
    pub gate_seed: u32,

    // 5. Print / Social White Border
    pub border_enabled: bool,
    /// 0.0 ..= 25.0 (% of short edge)
    pub border_thickness: f32,
    /// "original" | "4:5" | "1:1" | "3:2" | "polaroid"
    pub border_aspect: String,
    /// "white" | "warm" | "cream" | "black"
    pub border_color: String,
}

impl Default for StudioParams {
    fn default() -> Self {
        Self {
            rotation: 0,
            crop_aspect: String::new(),
            crop_offset: 0.0,
            lut_id: None,
            lut_strength: 100.0,
            contrast: 0.0,
            fade: 0.0,
            warmth: 0.0,
            tint: 0.0,
            saturation: 0.0,
            halation: 0.0,
            vignette: 0.0,
            grain_amount: 0.0,
            grain_size: 1.2,
            grain_chroma: 20.0,
            grain_seed: 42,
            gate_enabled: false,
            gate_style: "lab".to_string(),
            gate_thickness: 0.45,
            gate_roughness: 60.0,
            gate_flecks: 35.0,
            gate_softness: 12.0,
            gate_seed: 7,
            border_enabled: false,
            border_thickness: 2.5,
            border_aspect: "4:5".to_string(),
            border_color: "white".to_string(),
        }
    }
}

/// Apply the full analog studio pipeline to an RGB image.
pub fn apply_pipeline(src: &RgbImage, p: &StudioParams, lut: Option<&Lut3D>) -> RgbImage {
    let mut img = match p.rotation % 360 {
        90 => image::imageops::rotate90(src),
        180 => image::imageops::rotate180(src),
        270 => image::imageops::rotate270(src),
        _ => src.clone(),
    };

    // Optional aspect crop (e.g. 4:5 for Instagram) before borders/vignette
    if !p.crop_aspect.is_empty() && p.crop_aspect != "none" {
        img = apply_aspect_crop(&img, &p.crop_aspect, p.crop_offset);
    }

    // Step 1: 3D LUT with intensity blend
    let lut_alpha = (p.lut_strength / 100.0).clamp(0.0, 1.0);
    if let (Some(lut), true) = (lut, lut_alpha > 0.001) {
        for px in img.pixels_mut() {
            let mapped = lut.apply_rgb(px.0);
            if lut_alpha >= 0.999 {
                px.0 = mapped;
            } else {
                let inv = 1.0 - lut_alpha;
                px.0 = [
                    (px.0[0] as f32 * inv + mapped[0] as f32 * lut_alpha).round() as u8,
                    (px.0[1] as f32 * inv + mapped[1] as f32 * lut_alpha).round() as u8,
                    (px.0[2] as f32 * inv + mapped[2] as f32 * lut_alpha).round() as u8,
                ];
            }
        }
    }

    // Step 2: Tone, Warmth/Tint, Saturation, Vignette
    if p.contrast.abs() > 0.01
        || p.fade > 0.01
        || p.warmth.abs() > 0.01
        || p.tint.abs() > 0.01
        || p.saturation.abs() > 0.01
        || p.vignette > 0.01
    {
        apply_tone_and_vignette(&mut img, p);
    }

    // Step 3: Film Halation (red-orange bloom around bright highlights)
    if p.halation > 0.5 {
        apply_halation(&mut img, (p.halation / 100.0).clamp(0.0, 1.0));
    }

    // Step 4: Organic Silver-Halide Film Grain
    if p.grain_amount > 0.5 {
        apply_film_grain(
            &mut img,
            (p.grain_amount / 100.0).clamp(0.0, 1.0),
            p.grain_size.clamp(0.5, 3.0),
            (p.grain_chroma / 100.0).clamp(0.0, 1.0),
            p.grain_seed,
        );
    }

    // Step 5: Irregular Black Film-Scan Gate & Edge Flecks
    if p.gate_enabled {
        apply_scan_gate(&mut img, p);
    }

    // Step 6: Print / Social White Border
    if p.border_enabled {
        img = apply_print_border(&img, p);
    }

    img
}

fn apply_tone_and_vignette(img: &mut RgbImage, p: &StudioParams) {
    let (w, h) = img.dimensions();
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let max_r2 = cx * cx + cy * cy;

    let contrast_k = 1.0 + (p.contrast / 100.0) * 1.4;
    let fade_lift = (p.fade / 100.0) * 0.16; // soft toe lift up to ~40/255
    let warm = (p.warmth / 100.0) * 0.14;
    let tint = (p.tint / 100.0) * 0.10;
    let sat_k = 1.0 + (p.saturation / 100.0);
    let vig_strength = (p.vignette / 100.0) * 0.65;

    for (y, row) in img.rows_mut().enumerate() {
        let dy = (y as f32 + 0.5) - cy;
        let dy2 = dy * dy;
        for (x, px) in row.enumerate() {
            let mut r = px.0[0] as f32 / 255.0;
            let mut g = px.0[1] as f32 / 255.0;
            let mut b = px.0[2] as f32 / 255.0;

            // Warmth & Tint
            if warm.abs() > 1e-4 || tint.abs() > 1e-4 {
                r = (r + warm + tint * 0.5).clamp(0.0, 1.0);
                g = (g - tint * 0.6).clamp(0.0, 1.0);
                b = (b - warm + tint * 0.5).clamp(0.0, 1.0);
            }

            // Contrast around mid-grey
            if (contrast_k - 1.0).abs() > 1e-4 {
                r = ((r - 0.5) * contrast_k + 0.5).clamp(0.0, 1.0);
                g = ((g - 0.5) * contrast_k + 0.5).clamp(0.0, 1.0);
                b = ((b - 0.5) * contrast_k + 0.5).clamp(0.0, 1.0);
            }

            // Saturation
            if (sat_k - 1.0).abs() > 1e-4 {
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                r = (luma + (r - luma) * sat_k).clamp(0.0, 1.0);
                g = (luma + (g - luma) * sat_k).clamp(0.0, 1.0);
                b = (luma + (b - luma) * sat_k).clamp(0.0, 1.0);
            }

            // Matte fade (lifted shadows, preserved highlights)
            if fade_lift > 1e-4 {
                let scale = 1.0 - fade_lift * 0.85;
                r = (fade_lift + r * scale).clamp(0.0, 1.0);
                g = (fade_lift + g * scale).clamp(0.0, 1.0);
                b = (fade_lift + b * scale).clamp(0.0, 1.0);
            }

            // Vignette
            if vig_strength > 1e-4 && max_r2 > 1.0 {
                let dx = (x as f32 + 0.5) - cx;
                let r2 = (dx * dx + dy2) / max_r2; // 0 at center, 1 at corners
                let falloff = (1.0 - vig_strength * r2 * r2).clamp(0.15, 1.0);
                r *= falloff;
                g *= falloff;
                b *= falloff;
            }

            px.0 = [
                (r * 255.0).round() as u8,
                (g * 255.0).round() as u8,
                (b * 255.0).round() as u8,
            ];
        }
    }
}

/// Fast film halation: downscale bright highlight mask, blur twice, screen-blend
/// warm red-orange halo back onto the image.
fn apply_halation(img: &mut RgbImage, strength: f32) {
    let (w, h) = img.dimensions();
    if w < 16 || h < 16 {
        return;
    }

    // Work on a 1/4-resolution grid for speed and resolution independence.
    let bw = (w / 4).max(8) as usize;
    let bh = (h / 4).max(8) as usize;
    let mut mask = vec![0.0f32; bw * bh];

    let threshold = 0.78f32;
    let inv_span = 1.0 / (1.0 - threshold);
    for by in 0..bh {
        let sy = ((by as f32 + 0.5) * h as f32 / bh as f32) as u32;
        let sy = sy.min(h - 1);
        for bx in 0..bw {
            let sx = ((bx as f32 + 0.5) * w as f32 / bw as f32) as u32;
            let sx = sx.min(w - 1);
            let px = img.get_pixel(sx, sy).0;
            let luma = (0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32) / 255.0;
            if luma > threshold {
                let t = ((luma - threshold) * inv_span).clamp(0.0, 1.0);
                mask[by * bw + bx] = t * t;
            }
        }
    }

    // Two-pass separable box blur proportional to image short edge (~1.4% radius)
    let radius = ((bw.min(bh) as f32) * 0.022).round().clamp(2.0, 28.0) as usize;
    let mut tmp = vec![0.0f32; bw * bh];
    for _ in 0..2 {
        box_blur_h(&mask, &mut tmp, bw, bh, radius);
        box_blur_v(&tmp, &mut mask, bw, bh, radius);
    }

    // Screen-blend warm film halation glow
    let gain = strength * 0.85;
    for y in 0..h {
        let fy = (y as f32 + 0.5) * bh as f32 / h as f32 - 0.5;
        let y0 = (fy.floor() as isize).clamp(0, bh as isize - 1) as usize;
        let y1 = (y0 + 1).min(bh - 1);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);

        for x in 0..w {
            let fx = (x as f32 + 0.5) * bw as f32 / w as f32 - 0.5;
            let x0 = (fx.floor() as isize).clamp(0, bw as isize - 1) as usize;
            let x1 = (x0 + 1).min(bw - 1);
            let tx = (fx - x0 as f32).clamp(0.0, 1.0);

            let top = mask[y0 * bw + x0] * (1.0 - tx) + mask[y0 * bw + x1] * tx;
            let bot = mask[y1 * bw + x0] * (1.0 - tx) + mask[y1 * bw + x1] * tx;
            let glow = (top * (1.0 - ty) + bot * ty) * gain;
            if glow < 1e-4 {
                continue;
            }

            let px = img.get_pixel_mut(x, y);
            let r = px.0[0] as f32 / 255.0;
            let g = px.0[1] as f32 / 255.0;
            let b = px.0[2] as f32 / 255.0;

            let hr = (glow * 1.00).min(0.95);
            let hg = (glow * 0.28).min(0.95);
            let hb = (glow * 0.06).min(0.95);

            // Screen blend
            let nr = 1.0 - (1.0 - r) * (1.0 - hr);
            let ng = 1.0 - (1.0 - g) * (1.0 - hg);
            let nb = 1.0 - (1.0 - b) * (1.0 - hb);

            px.0 = [
                (nr.clamp(0.0, 1.0) * 255.0).round() as u8,
                (ng.clamp(0.0, 1.0) * 255.0).round() as u8,
                (nb.clamp(0.0, 1.0) * 255.0).round() as u8,
            ];
        }
    }
}

fn box_blur_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    for y in 0..h {
        let row = y * w;
        let mut sum = src[row] * (r + 1) as f32;
        for i in 1..=r {
            sum += src[row + i.min(w - 1)];
        }
        for x in 0..w {
            dst[row + x] = sum * inv;
            let add_idx = (x + r + 1).min(w - 1);
            let sub_idx = x.saturating_sub(r);
            sum += src[row + add_idx] - src[row + sub_idx];
        }
    }
}

fn box_blur_v(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    for x in 0..w {
        let mut sum = src[x] * (r + 1) as f32;
        for i in 1..=r {
            sum += src[i.min(h - 1) * w + x];
        }
        for y in 0..h {
            dst[y * w + x] = sum * inv;
            let add_idx = (y + r + 1).min(h - 1);
            let sub_idx = y.saturating_sub(r);
            sum += src[add_idx * w + x] - src[sub_idx * w + x];
        }
    }
}

/// Resolution-independent organic silver-halide film grain.
/// Uses a coarse noise lattice scaled to the image's short edge so grain clumps
/// look identical in the 1400 px preview and the 7728 px export.
fn apply_film_grain(img: &mut RgbImage, amount: f32, size: f32, chroma: f32, seed: u32) {
    let (w, h) = img.dimensions();
    let short = w.min(h) as f32;
    // Reference grain pitch: at size=1.0, ~1400 grains across the short edge.
    let grid_short = (1400.0 / size).clamp(short.min(240.0), short);
    let scale = grid_short / short;
    let gw = ((w as f32 * scale).round() as usize).max(4);
    let gh = ((h as f32 * scale).round() as usize).max(4);

    // Precompute gaussian-like noise lattice (3 channels: luma, cb, cr)
    let mut n_l = vec![0.0f32; gw * gh];
    let mut n_r = vec![0.0f32; gw * gh];
    let mut n_b = vec![0.0f32; gw * gh];

    let mut state = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA076_1D64_78BD_642F;
    if state == 0 {
        state = 0x1234_5678_9ABC_DEF0;
    }
    for i in 0..(gw * gh) {
        // Sum of 3 uniforms -> approximate Gaussian in [-1, 1]
        let g1 = (rand_f32(&mut state) + rand_f32(&mut state) + rand_f32(&mut state) - 1.5) * 0.85;
        n_l[i] = g1;
        if chroma > 0.01 {
            n_r[i] = (rand_f32(&mut state) + rand_f32(&mut state) - 1.0) * 0.9;
            n_b[i] = (rand_f32(&mut state) + rand_f32(&mut state) - 1.0) * 0.9;
        }
    }

    let strength = amount * 46.0; // max ~46/255 std swing in midtones

    for y in 0..h {
        let gy = (y as f32) * (gh - 1) as f32 / (h - 1).max(1) as f32;
        let y0 = (gy.floor() as usize).min(gh - 1);
        let y1 = (y0 + 1).min(gh - 1);
        let ty = gy - y0 as f32;

        for x in 0..w {
            let gx = (x as f32) * (gw - 1) as f32 / (w - 1).max(1) as f32;
            let x0 = (gx.floor() as usize).min(gw - 1);
            let x1 = (x0 + 1).min(gw - 1);
            let tx = gx - x0 as f32;

            let i00 = y0 * gw + x0;
            let i10 = y0 * gw + x1;
            let i01 = y1 * gw + x0;
            let i11 = y1 * gw + x1;

            let nl = bilerp(n_l[i00], n_l[i10], n_l[i01], n_l[i11], tx, ty);
            let px = img.get_pixel_mut(x, y);
            let luma = (0.299 * px.0[0] as f32 + 0.587 * px.0[1] as f32 + 0.114 * px.0[2] as f32) / 255.0;

            // Silver-halide response curve: strongest in midtones/upper shadows,
            // softer in pure blacks and blown highlights.
            let weight = 0.25 + 0.75 * (4.0 * luma * (1.0 - luma)).powf(0.6);
            let dl = nl * strength * weight;

            let (dr, dg, db) = if chroma > 0.01 {
                let cr = bilerp(n_r[i00], n_r[i10], n_r[i01], n_r[i11], tx, ty) * strength * weight * chroma * 0.55;
                let cb = bilerp(n_b[i00], n_b[i10], n_b[i01], n_b[i11], tx, ty) * strength * weight * chroma * 0.55;
                (dl + cr, dl - (cr + cb) * 0.25, dl + cb)
            } else {
                (dl, dl, dl)
            };

            px.0 = [
                (px.0[0] as f32 + dr).round().clamp(0.0, 255.0) as u8,
                (px.0[1] as f32 + dg).round().clamp(0.0, 255.0) as u8,
                (px.0[2] as f32 + db).round().clamp(0.0, 255.0) as u8,
            ];
        }
    }
}

/// Authentic 35mm Noritsu/Frontier lab-scan black sliver border:
/// razor-thin, crisp black edges with sharp 90-degree corners, subtle per-side
/// thickness variation, slight film-strip tilt/taper, and optional partial
/// step-offs along edges (no fake floating blobs).
fn apply_scan_gate(img: &mut RgbImage, p: &StudioParams) {
    let (w, h) = img.dimensions();
    let short = w.min(h) as f32;
    if short < 16.0 {
        return;
    }

    let base_thick = ((p.gate_thickness.clamp(0.1, 2.5) / 100.0) * short).max(1.2);
    let asym = p.gate_roughness.clamp(0.0, 100.0) / 100.0;
    let micro = p.gate_flecks.clamp(0.0, 100.0) / 100.0;
    let feather = 0.45 + (p.gate_softness.clamp(0.0, 100.0) / 100.0) * (short * 0.0022);

    // Choose per-side (start_mul, end_mul) so the border looks like a real
    // slightly off-center / slightly tilted 35mm negative in a lab scanner.
    let mut s = (p.gate_seed as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(0xD1B5_4A32_D192_ED03);

    let mut side_spans = [(1.0f32, 1.0f32); 4]; // top, bottom, left, right
    match p.gate_style.as_str() {
        "partial" => {
            // 1 or 2 sides are nearly clean (0..0.15x), others have crisp slivers & tapers
            let clean_side = (rand_u32(&mut s) % 4) as usize;
            let partial_side = (clean_side + 1 + (rand_u32(&mut s) % 3) as usize) % 4;
            for i in 0..4 {
                if i == clean_side {
                    side_spans[i] = (0.0, rand_f32(&mut s) * 0.25 * asym);
                } else if i == partial_side {
                    let a = 0.4 + rand_f32(&mut s) * 0.9;
                    let b = 0.0;
                    side_spans[i] = if rand_u32(&mut s) % 2 == 0 { (a, b) } else { (b, a) };
                } else {
                    let a = 0.45 + rand_f32(&mut s) * 0.85;
                    let b = (a + (rand_f32(&mut s) - 0.5) * 0.7 * asym).max(0.0);
                    side_spans[i] = (a, b);
                }
            }
        }
        "full" => {
            // All 4 sides clearly present, subtle realistic scanner unevenness
            for span in &mut side_spans {
                let mid = 0.65 + rand_f32(&mut s) * 0.75;
                let tilt = (rand_f32(&mut s) - 0.5) * 0.55 * asym;
                *span = ((mid - tilt).max(0.35), (mid + tilt).max(0.35));
            }
        }
        _ => {
            // "lab" (default): authentic Frontier/Noritsu look — crisp thin lines on
            // most sides, slight natural tilt/taper, occasional side very thin or partial.
            let thin_side = (rand_u32(&mut s) % 4) as usize;
            for i in 0..4 {
                if i == thin_side && asym > 0.25 {
                    let a = 0.05 + rand_f32(&mut s) * 0.35;
                    let b = (0.5 + rand_f32(&mut s) * 0.7) * asym;
                    side_spans[i] = if rand_u32(&mut s) % 2 == 0 { (a, b) } else { (b, a) };
                } else {
                    let mid = 0.55 + rand_f32(&mut s) * 0.85;
                    let tilt = (rand_f32(&mut s) - 0.5) * 0.75 * asym;
                    side_spans[i] = ((mid - tilt).max(0.15), (mid + tilt).max(0.15));
                }
            }
        }
    }

    let top_edge = build_lab_edge(w as usize, base_thick, side_spans[0], asym, micro, p.gate_seed ^ 0x1111);
    let bot_edge = build_lab_edge(w as usize, base_thick, side_spans[1], asym, micro, p.gate_seed ^ 0x2222);
    let left_edge = build_lab_edge(h as usize, base_thick, side_spans[2], asym, micro, p.gate_seed ^ 0x3333);
    let right_edge = build_lab_edge(h as usize, base_thick, side_spans[3], asym, micro, p.gate_seed ^ 0x4444);

    let gate_rgb = [5.0f32, 5.0f32, 5.0f32];
    let max_margin = (base_thick * 2.6 + feather + 4.0).ceil() as u32;

    for y in 0..h {
        let near_tb = y < max_margin || y + max_margin >= h;
        let ly = left_edge[y as usize];
        let ry = right_edge[y as usize];
        let yf = y as f32 + 0.5;

        for x in 0..w {
            if !near_tb && x >= max_margin && x + max_margin < w {
                continue;
            }
            let xf = x as f32 + 0.5;
            let tx = top_edge[x as usize];
            let bx = bot_edge[x as usize];

            // Sharp 90-degree inner rectangle SDF (no artificial rounding)
            let dl = if ly > 0.1 { xf - ly } else { 1e6 };
            let dr = if ry > 0.1 { (w as f32 - ry) - xf } else { 1e6 };
            let dt = if tx > 0.1 { yf - tx } else { 1e6 };
            let db = if bx > 0.1 { (h as f32 - bx) - yf } else { 1e6 };
            let signed_dist = dl.min(dr).min(dt).min(db);

            if signed_dist < feather * 0.6 {
                let mask = smoothstep(-feather * 0.5, feather * 0.5, signed_dist);
                let px = img.get_pixel_mut(x, y);
                let inv = 1.0 - mask;
                px.0 = [
                    (px.0[0] as f32 * mask + gate_rgb[0] * inv).round().clamp(0.0, 255.0) as u8,
                    (px.0[1] as f32 * mask + gate_rgb[1] * inv).round().clamp(0.0, 255.0) as u8,
                    (px.0[2] as f32 * mask + gate_rgb[2] * inv).round().clamp(0.0, 255.0) as u8,
                ];
            }
        }
    }
}

/// Build a razor-thin, crisp 1D lab-scanner edge profile with linear film-strip
/// taper, optional subtle step-off (like a partial film-gate edge), and fine
/// micro-roughness.
fn build_lab_edge(
    len: usize,
    base: f32,
    (m0, m1): (f32, f32),
    asym: f32,
    micro: f32,
    seed: u32,
) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    if len < 4 {
        return out;
    }

    let mut s = (seed as u64).wrapping_mul(0x517C_C1B7_2722_0A95) ^ 0xA5A5_5A5A;

    // Optional clean step-off along one part of the edge (like a partial scanner mask sliver)
    let has_step = asym > 0.4 && rand_f32(&mut s) < 0.35;
    let step_pos = 0.25 + rand_f32(&mut s) * 0.50;
    let step_drop = 0.45 + rand_f32(&mut s) * 0.55;
    let step_right = rand_u32(&mut s) % 2 == 0;

    // Very fine high-frequency micro-irregularity (film emulsion / gate micro-grain)
    let n_fine = 180usize;
    let mut fine = vec![0.0f32; n_fine + 1];
    for v in &mut fine {
        *v = rand_f32(&mut s) - 0.5;
    }

    // Subtle low-frequency film-carrier bow
    let n_low = 8usize;
    let mut low = vec![0.0f32; n_low + 1];
    for v in &mut low {
        *v = rand_f32(&mut s) - 0.5;
    }

    for i in 0..len {
        let u = i as f32 / (len - 1).max(1) as f32;
        let mut thick = base * (m0 * (1.0 - u) + m1 * u);

        if has_step {
            let after = if step_right { u > step_pos } else { u < step_pos };
            if after {
                thick *= 1.0 - step_drop * asym;
            }
        }

        if thick > 0.15 {
            // Low-freq gentle bow
            let tl = u * (n_low - 1) as f32;
            let kl = (tl.floor() as usize).min(n_low - 1);
            let fl = tl - kl as f32;
            let vl = low[kl] * (1.0 - fl) + low[kl + 1] * fl;

            // Fine crisp micro-roughness along the hairline
            let tf = u * (n_fine - 1) as f32;
            let kf = (tf.floor() as usize).min(n_fine - 1);
            let ff = tf - kf as f32;
            let vf = fine[kf] * (1.0 - ff) + fine[kf + 1] * ff;

            thick += base * (vl * 0.22 * asym + vf * 0.32 * micro);
        }

        out[i] = thick.max(0.0);
    }

    // Occasional tiny crisp micro-nick along the hairline
    if micro > 0.15 {
        let nicks = (2.0 + micro * 8.0) as usize;
        for _ in 0..nicks {
            let c = (rand_f32(&mut s) * len as f32) as isize;
            let hw = ((0.001 + rand_f32(&mut s) * 0.003) * len as f32).max(1.0);
            let amp = base * micro * (0.25 + rand_f32(&mut s) * 0.45);
            let i0 = (c - hw.ceil() as isize).max(0) as usize;
            let i1 = (c + hw.ceil() as isize).min(len as isize - 1) as usize;
            for i in i0..=i1 {
                if out[i] > 0.2 {
                    let d = ((i as isize - c) as f32 / hw).abs();
                    if d < 1.0 {
                        out[i] += amp * (1.0 - d * d);
                    }
                }
            }
        }
    }

    out
}

/// Crop image to target aspect ratio ("4:5" or "1:1") with slide offset (-100..100).
fn apply_aspect_crop(src: &RgbImage, aspect: &str, offset_pct: f32) -> RgbImage {
    let target = match aspect {
        "4:5" => 4.0 / 5.0,
        "1:1" => 1.0,
        _ => return src.clone(),
    };
    let (w, h) = src.dimensions();
    if w < 4 || h < 4 {
        return src.clone();
    }
    let cur = w as f32 / h as f32;
    let t = ((offset_pct.clamp(-100.0, 100.0) + 100.0) * 0.5) / 100.0; // 0..1

    let (x0, y0, cw, ch) = if cur > target {
        // Wider than target -> crop width (left/right)
        let cw = ((h as f32 * target).round() as u32).clamp(1, w);
        let slack = w.saturating_sub(cw);
        let x0 = ((slack as f32) * t).round() as u32;
        (x0, 0, cw, h)
    } else {
        // Taller than target -> crop height (top/bottom)
        let ch = ((w as f32 / target).round() as u32).clamp(1, h);
        let slack = h.saturating_sub(ch);
        let y0 = ((slack as f32) * t).round() as u32;
        (0, y0, w, ch)
    };

    image::imageops::crop_imm(src, x0, y0, cw, ch).to_image()
}

/// Add a classic white / warm paper / Polaroid / social-aspect print border.
fn apply_print_border(src: &RgbImage, p: &StudioParams) -> RgbImage {
    let (w, h) = src.dimensions();
    let short = w.min(h) as f32;
    let pad = ((p.border_thickness.clamp(0.0, 25.0) / 100.0) * short).round() as u32;

    let paper = match p.border_color.as_str() {
        "white" => Rgb([255, 255, 255]),
        "cream" => Rgb([243, 237, 224]),
        "black" => Rgb([17, 17, 17]),
        _ => Rgb([250, 248, 243]), // "warm" archival baryta paper
    };

    let (mut cw, mut ch, ox, oy) = match p.border_aspect.as_str() {
        "polaroid" => {
            let side = pad.max((short * 0.055).round() as u32);
            let bottom = (side as f32 * 3.1).round() as u32;
            (w + side * 2, h + side + bottom, side, side)
        }
        "4:5" => fit_aspect(w, h, pad, 4.0 / 5.0),
        "5:4" => fit_aspect(w, h, pad, 5.0 / 4.0),
        "2:3" => fit_aspect(w, h, pad, 2.0 / 3.0),
        "3:2" => fit_aspect(w, h, pad, 3.0 / 2.0),
        "1:1" => fit_aspect(w, h, pad, 1.0),
        _ => (w + pad * 2, h + pad * 2, pad, pad),
    };

    cw = cw.max(w);
    ch = ch.max(h);

    let mut canvas = RgbImage::from_pixel(cw, ch, paper);
    for y in 0..h {
        for x in 0..w {
            canvas.put_pixel(ox + x, oy + y, *src.get_pixel(x, y));
        }
    }
    canvas
}

fn fit_aspect(w: u32, h: u32, min_pad: u32, target_ratio: f32) -> (u32, u32, u32, u32) {
    // Horizontal photo -> vertical canvas: edge-to-edge left/right, white bars ONLY top & bottom.
    if w > h && target_ratio < 1.0 {
        let cw = w;
        let ch = ((w as f32) / target_ratio).round().max(h as f32) as u32;
        return (cw, ch, 0, (ch.saturating_sub(h)) / 2);
    }
    // Vertical photo -> horizontal canvas: edge-to-edge top/bottom, white bars ONLY left & right.
    if h > w && target_ratio > 1.0 {
        let ch = h;
        let cw = ((h as f32) * target_ratio).round().max(w as f32) as u32;
        return (cw, ch, (cw.saturating_sub(w)) / 2, 0);
    }
    let min_w = (w + min_pad * 2) as f32;
    let min_h = (h + min_pad * 2) as f32;
    let cur = min_w / min_h;
    let (cw, ch) = if cur > target_ratio {
        (min_w.round() as u32, (min_w / target_ratio).round() as u32)
    } else {
        ((min_h * target_ratio).round() as u32, min_h.round() as u32)
    };
    let ox = (cw.saturating_sub(w)) / 2;
    let oy = (ch.saturating_sub(h)) / 2;
    (cw, ch, ox, oy)
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn bilerp(a: f32, b: f32, c: f32, d: f32, tx: f32, ty: f32) -> f32 {
    let top = a * (1.0 - tx) + b * tx;
    let bot = c * (1.0 - tx) + d * tx;
    top * (1.0 - ty) + bot * ty
}

#[inline]
fn rand_u32(state: &mut u64) -> u32 {
    // SplitMix64 step
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 32) as u32
}

#[inline]
fn rand_f32(state: &mut u64) -> f32 {
    (rand_u32(state) as f32) / (u32::MAX as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_params_is_identity() {
        let img = RgbImage::from_pixel(32, 24, Rgb([120, 140, 160]));
        let out = apply_pipeline(&img, &StudioParams::default(), None);
        assert_eq!(out.dimensions(), (32, 24));
        assert_eq!(out.get_pixel(16, 12).0, [120, 140, 160]);
    }

    #[test]
    fn full_analog_pipeline_runs_and_adds_border() {
        let mut img = RgbImage::from_pixel(120, 80, Rgb([180, 170, 150]));
        // Bright highlight spot for halation
        for y in 30..45 {
            for x in 50..65 {
                img.put_pixel(x, y, Rgb([255, 250, 240]));
            }
        }
        let params = StudioParams {
            fade: 25.0,
            halation: 50.0,
            grain_amount: 40.0,
            gate_enabled: true,
            gate_style: "filed".to_string(),
            gate_thickness: 2.0,
            gate_roughness: 70.0,
            gate_flecks: 60.0,
            border_enabled: true,
            border_thickness: 10.0,
            border_aspect: "4:5".to_string(),
            border_color: "warm".to_string(),
            ..Default::default()
        };
        let out = apply_pipeline(&img, &params, None);
        // Outer corner should be warm paper
        assert_eq!(out.get_pixel(0, 0).0, [250, 248, 243]);
        // Aspect ratio should be ~4:5
        let (ow, oh) = out.dimensions();
        let ratio = ow as f32 / oh as f32;
        assert!((ratio - 0.8).abs() < 0.02, "expected ~4:5, got {ow}x{oh}");
    }
}
