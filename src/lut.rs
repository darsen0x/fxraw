//! Native 3D `.cube` LUT post-processing for two-step recipes (e.g. camera
//! develops RAW to clean Provia, then `fxraw` applies the calibrated Ricoh GR II
//! Positive Film 3D LUT in memory while preserving all camera EXIF/ICC metadata).

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

/// Built-in calibrated Fujifilm X-Trans 5 (Provia) -> Ricoh GR II Positive Film LUT.
pub const BUILTIN_GR2_POSITIVE: &str = "builtin:gr2-positive-film";

static GR2_POSITIVE_CUBE_SRC: &str =
    include_str!("../data/luts/gr2-positive-film-xtrans5-33.cube");

static GR2_POSITIVE_LUT: LazyLock<Lut3D> = LazyLock::new(|| {
    Lut3D::parse(GR2_POSITIVE_CUBE_SRC).expect("invalid built-in GR II Positive Film .cube LUT")
});

/// A parsed Adobe/Iridas 3D `.cube` lookup table (Red fastest, then Green, then Blue).
#[derive(Debug, Clone)]
pub struct Lut3D {
    size: usize,
    domain_min: [f32; 3],
    domain_max: [f32; 3],
    table: Vec<[f32; 3]>,
}

impl Lut3D {
    /// Parse a `.cube` 3D LUT from text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut size: Option<usize> = None;
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        let mut table: Vec<[f32; 3]> = Vec::new();

        for (line_no, raw_line) in text.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let first = match parts.next() {
                Some(tok) => tok,
                None => continue,
            };

            if first.eq_ignore_ascii_case("TITLE") || first.eq_ignore_ascii_case("DESCRIPTION") {
                continue;
            }
            if first.eq_ignore_ascii_case("LUT_3D_SIZE") {
                let n: usize = parts
                    .next()
                    .ok_or_else(|| format!("line {}: missing LUT_3D_SIZE value", line_no + 1))?
                    .parse()
                    .map_err(|_| format!("line {}: invalid LUT_3D_SIZE", line_no + 1))?;
                if !(2..=256).contains(&n) {
                    return Err(format!("LUT_3D_SIZE must be 2..=256, got {n}"));
                }
                size = Some(n);
                table.reserve(n * n * n);
                continue;
            }
            if first.eq_ignore_ascii_case("DOMAIN_MIN") {
                domain_min = parse_triple(&mut parts, line_no + 1)?;
                continue;
            }
            if first.eq_ignore_ascii_case("DOMAIN_MAX") {
                domain_max = parse_triple(&mut parts, line_no + 1)?;
                continue;
            }
            if first.starts_with(|c: char| c.is_ascii_alphabetic()) {
                // Skip other metadata keywords (e.g. LUT_3D_INPUT_RANGE)
                continue;
            }

            let r: f32 = first
                .parse()
                .map_err(|_| format!("line {}: invalid float '{first}'", line_no + 1))?;
            let g: f32 = parts
                .next()
                .ok_or_else(|| format!("line {}: expected 3 floats", line_no + 1))?
                .parse()
                .map_err(|_| format!("line {}: invalid green float", line_no + 1))?;
            let b: f32 = parts
                .next()
                .ok_or_else(|| format!("line {}: expected 3 floats", line_no + 1))?
                .parse()
                .map_err(|_| format!("line {}: invalid blue float", line_no + 1))?;
            table.push([r, g, b]);
        }

        let size = size.ok_or_else(|| "missing LUT_3D_SIZE header".to_string())?;
        let expected = size * size * size;
        if table.len() != expected {
            return Err(format!(
                "expected {expected} RGB entries for size {size}, found {}",
                table.len()
            ));
        }
        Ok(Self {
            size,
            domain_min,
            domain_max,
            table,
        })
    }

    #[inline]
    fn at(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        self.table[(b * self.size + g) * self.size + r]
    }

    /// Tetrahedral 3D LUT interpolation on an 8-bit sRGB pixel.
    #[inline]
    pub fn apply_rgb(&self, rgb: [u8; 3]) -> [u8; 3] {
        let max_idx = (self.size - 1) as f32;
        let norm = |v: u8, ch: usize| -> f32 {
            let x = v as f32 / 255.0;
            let span = (self.domain_max[ch] - self.domain_min[ch]).max(1e-6);
            ((x - self.domain_min[ch]) / span).clamp(0.0, 1.0) * max_idx
        };

        let rx = norm(rgb[0], 0);
        let gy = norm(rgb[1], 1);
        let bz = norm(rgb[2], 2);

        let r0 = (rx.floor() as usize).min(self.size - 2);
        let g0 = (gy.floor() as usize).min(self.size - 2);
        let b0 = (bz.floor() as usize).min(self.size - 2);
        let r1 = r0 + 1;
        let g1 = g0 + 1;
        let b1 = b0 + 1;

        let fx = rx - r0 as f32;
        let fy = gy - g0 as f32;
        let fz = bz - b0 as f32;

        let c000 = self.at(r0, g0, b0);
        let c111 = self.at(r1, g1, b1);

        let out = if fx >= fy {
            if fy >= fz {
                let c100 = self.at(r1, g0, b0);
                let c110 = self.at(r1, g1, b0);
                tetra(c000, c100, c110, c111, fx, fy, fz)
            } else if fx >= fz {
                let c100 = self.at(r1, g0, b0);
                let c101 = self.at(r1, g0, b1);
                tetra(c000, c100, c101, c111, fx, fz, fy)
            } else {
                let c001 = self.at(r0, g0, b1);
                let c101 = self.at(r1, g0, b1);
                tetra(c000, c001, c101, c111, fz, fx, fy)
            }
        } else if fz >= fy {
            let c001 = self.at(r0, g0, b1);
            let c011 = self.at(r0, g1, b1);
            tetra(c000, c001, c011, c111, fz, fy, fx)
        } else if fz >= fx {
            let c010 = self.at(r0, g1, b0);
            let c011 = self.at(r0, g1, b1);
            tetra(c000, c010, c011, c111, fy, fz, fx)
        } else {
            let c010 = self.at(r0, g1, b0);
            let c110 = self.at(r1, g1, b0);
            tetra(c000, c010, c110, c111, fy, fx, fz)
        };

        [
            (out[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (out[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (out[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    }
}

#[inline]
fn tetra(
    c0: [f32; 3],
    c1: [f32; 3],
    c2: [f32; 3],
    c3: [f32; 3],
    f1: f32,
    f2: f32,
    f3: f32,
) -> [f32; 3] {
    [
        c0[0] + f1 * (c1[0] - c0[0]) + f2 * (c2[0] - c1[0]) + f3 * (c3[0] - c2[0]),
        c0[1] + f1 * (c1[1] - c0[1]) + f2 * (c2[1] - c1[1]) + f3 * (c3[1] - c2[1]),
        c0[2] + f1 * (c1[2] - c0[2]) + f2 * (c2[2] - c1[2]) + f3 * (c3[2] - c2[2]),
    ]
}

fn parse_triple<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    line_no: usize,
) -> Result<[f32; 3], String> {
    let mut out = [0.0f32; 3];
    for slot in &mut out {
        *slot = parts
            .next()
            .ok_or_else(|| format!("line {line_no}: expected 3 floats"))?
            .parse()
            .map_err(|_| format!("line {line_no}: invalid float"))?;
    }
    Ok(out)
}

/// Check whether a recipe LUT specifier is syntactically valid.
pub fn is_valid_spec(spec: &str) -> bool {
    if spec == BUILTIN_GR2_POSITIVE {
        return true;
    }
    let trimmed = spec.trim();
    !trimmed.is_empty() && trimmed.to_ascii_lowercase().ends_with(".cube")
}

/// Load a built-in (`builtin:gr2-positive-film`) or file-path `.cube` 3D LUT.
pub fn load_lut(spec: &str) -> Result<Lut3D, String> {
    if spec == BUILTIN_GR2_POSITIVE {
        Ok(GR2_POSITIVE_LUT.clone())
    } else {
        let path = Path::new(spec);
        let text = fs::read_to_string(path)
            .map_err(|e| format!("could not read LUT '{}': {e}", path.display()))?;
        Lut3D::parse(&text).map_err(|e| format!("invalid LUT '{}': {e}", path.display()))
    }
}

/// Apply a built-in (`builtin:gr2-positive-film`) or file-path `.cube` 3D LUT
/// to JPEG bytes, returning a re-encoded high-quality JPEG with all original
/// EXIF/XMP/ICC segments preserved.
pub fn apply_to_jpeg(jpeg_bytes: &[u8], spec: &str) -> Result<Vec<u8>, String> {
    let owned_lut;
    let lut: &Lut3D = if spec == BUILTIN_GR2_POSITIVE {
        &GR2_POSITIVE_LUT
    } else {
        owned_lut = load_lut(spec)?;
        &owned_lut
    };

    let mut img = image::load_from_memory(jpeg_bytes)
        .map_err(|e| format!("could not decode JPEG for LUT pass: {e}"))?
        .to_rgb8();

    for pixel in img.pixels_mut() {
        pixel.0 = lut.apply_rgb(pixel.0);
    }

    let mut encoded = Vec::with_capacity(jpeg_bytes.len());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 96)
        .encode_image(&img)
        .map_err(|e| format!("could not encode LUT-graded JPEG: {e}"))?;

    Ok(preserve_jpeg_metadata(jpeg_bytes, &encoded))
}

/// Copy APP1 (EXIF/XMP) and APP2 (ICC) metadata segments from `original` into
/// `reencoded` right after SOI (and any leading APP0/JFIF header).
pub fn preserve_jpeg_metadata(original: &[u8], reencoded: &[u8]) -> Vec<u8> {
    if original.len() < 4
        || reencoded.len() < 4
        || original[0] != 0xFF
        || original[1] != 0xD8
        || reencoded[0] != 0xFF
        || reencoded[1] != 0xD8
    {
        return reencoded.to_vec();
    }

    let mut metadata: Vec<u8> = Vec::new();
    let mut i = 2usize;
    while i + 1 < original.len() {
        if original[i] != 0xFF {
            break;
        }
        while i < original.len() && original[i] == 0xFF {
            i += 1;
        }
        if i >= original.len() {
            break;
        }
        let marker = original[i];
        i += 1;
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        if i + 2 > original.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([original[i], original[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > original.len() {
            break;
        }
        if marker == 0xE1 || marker == 0xE2 {
            metadata.push(0xFF);
            metadata.push(marker);
            metadata.extend_from_slice(&original[i..i + seg_len]);
        }
        i += seg_len;
    }

    if metadata.is_empty() {
        return reencoded.to_vec();
    }

    // Insert after SOI (and after APP0 JFIF if present at byte 2).
    let mut insert_at = 2usize;
    if reencoded.len() >= 6 && reencoded[2] == 0xFF && reencoded[3] == 0xE0 {
        let app0_len = u16::from_be_bytes([reencoded[4], reencoded[5]]) as usize;
        if app0_len >= 2 && 4 + app0_len <= reencoded.len() {
            insert_at = 4 + app0_len;
        }
    }

    let mut out = Vec::with_capacity(reencoded.len() + metadata.len());
    out.extend_from_slice(&reencoded[..insert_at]);
    out.extend_from_slice(&metadata);
    out.extend_from_slice(&reencoded[insert_at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_gr2_positive_lut_parses_and_preserves_endpoints() {
        let lut = &*GR2_POSITIVE_LUT;
        assert_eq!(lut.size, 33);
        assert_eq!(lut.apply_rgb([0, 0, 0]), [0, 0, 0]);
        assert_eq!(lut.apply_rgb([255, 255, 255]), [255, 255, 255]);
        // Pure yellow should gain blue (GR II Positive Film pastel yellow signature)
        let yellow = lut.apply_rgb([220, 180, 10]);
        assert!(yellow[2] > 50, "expected pastel yellow blue lift, got {yellow:?}");
    }

    #[test]
    fn identity_cube_round_trips() {
        let cube = "\
TITLE \"Identity\"
LUT_3D_SIZE 2
0 0 0
1 0 0
0 1 0
1 1 0
0 0 1
1 0 1
0 1 1
1 1 1
";
        let lut = Lut3D::parse(cube).unwrap();
        for rgb in [[0, 0, 0], [255, 255, 255], [123, 45, 200], [180, 180, 180]] {
            assert_eq!(lut.apply_rgb(rgb), rgb);
        }
    }

    #[test]
    fn apply_to_jpeg_preserves_exif_segment() {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([128, 128, 128]));
        let mut base = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut base, 95)
            .encode_image(&img)
            .unwrap();
        // Inject synthetic APP1 EXIF segment
        let app1 = [0xFF, 0xE1, 0x00, 0x08, b'E', b'x', b'i', b'f', 0x00, 0x00];
        let mut with_exif = Vec::new();
        with_exif.extend_from_slice(&base[..2]);
        with_exif.extend_from_slice(&app1);
        with_exif.extend_from_slice(&base[2..]);

        let out = apply_to_jpeg(&with_exif, BUILTIN_GR2_POSITIVE).unwrap();
        assert!(out.windows(6).any(|w| w == b"Exif\x00\x00"));
        let decoded = image::load_from_memory(&out).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (4, 4));
    }
}
