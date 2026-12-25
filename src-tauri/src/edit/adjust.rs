//! Light and colour adjustments: exposure, brightness, contrast, highlights, shadows, whites,
//! blacks, temperature (`warmth`), tint, vibrance and saturation. The formulas are shared with the
//! GPU preview (src/editor/adjust.ts builds the same GLSL from the same constants) and pinned by
//! tests/shared/adjust-vectors.json. Clamping happens once, at the end.
//!
//! Per pixel, on unpremultiplied 0..1 sRGB values:
//! 1. per channel: to linear light, × 2^(2·exposure) × the white-balance gain, back to sRGB,
//!    × 2^brightness, then contrast about 0.5;
//! 2. with L = Rec.709 luma: highlights and shadows add `0.25 · amount · bump(L)` (bumps peak at
//!    L = 2/3 and 1/3 and are 0 at black and white);
//! 3. whites and blacks move the end points: `(c − b) / (w − b)`, b = −0.15·blacks, w = 1 − 0.15·whites;
//! 4. saturation scales the distance from L; vibrance does too, weighted by (1 − current saturation).
//!
//! 5. tone curves on the clamped colour (`curve.rs`: channel(master(c)));
//! 6. vignette (last): × `vignette_gain` of the pixel's place in the output.
//!
//! White balance is a per-channel gain in linear light (so black stays black and white stays
//! neutral-ish): R × 2^(0.5·temperature), B × 2^(−0.5·temperature), G × 2^(−0.35·tint),
//! renormalised to keep the luminance of white.

use super::curve::{lookup, TABLE};
use super::recipe::Recipe;
use image::RgbaImage;

/// Exposure ±1 is ±2 stops.
pub const EXPOSURE_EV: f32 = 2.0;
/// Highlights / shadows ±1 move their part of the tones by up to ±0.25.
pub const TONE_RANGE: f32 = 0.25;
/// Whites / blacks ±1 move the end points by ±0.15.
pub const ENDS_RANGE: f32 = 0.15;
/// Temperature ±1 is a red/blue gain of 2^±0.5 (half a stop each way).
pub const TEMP_STOPS: f32 = 0.5;
/// Tint ±1 is a green gain of 2^∓0.35.
pub const TINT_STOPS: f32 = 0.35;
/// Vignette ±1 is ±1.5 stops (a gain of 2^±1.5) at the output's corners.
pub const VIGNETTE_STOPS: f32 = 1.5;
/// The vignette starts this far from the centre (1 = a corner).
pub const VIGNETTE_START: f32 = 0.35;
/// The bumps `27/4 · L(1−L)²` and `27/4 · L²(1−L)` peak at 1.
const BUMP: f32 = 6.75;

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(l: f32) -> f32 {
    if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

/// The vignette's gain at (qx, qy), fractions of the output (0..1 each way): 1 inside
/// [`VIGNETTE_START`] of the centre (distance normalised to 1 at a corner), easing (smoothstep) to
/// 2^(1.5·amount) at the corners.
pub fn vignette_gain(qx: f32, qy: f32, amount: f32) -> f32 {
    let r = ((qx - 0.5).powi(2) + (qy - 0.5).powi(2)).sqrt() * std::f32::consts::SQRT_2;
    let t = ((r - VIGNETTE_START) / (1.0 - VIGNETTE_START)).clamp(0.0, 1.0);
    (VIGNETTE_STOPS * amount * t * t * (3.0 - 2.0 * t)).exp2()
}

/// White-balance gains (R, G, B) for a temperature and tint in −1..1, normalised so white keeps
/// its luminance.
pub fn wb_gains(temperature: f32, tint: f32) -> [f32; 3] {
    let g = [(TEMP_STOPS * temperature).exp2(), (-TINT_STOPS * tint).exp2(), (-TEMP_STOPS * temperature).exp2()];
    let n = LUMA[0] * g[0] + LUMA[1] * g[1] + LUMA[2] * g[2];
    g.map(|v| v / n)
}

/// The adjustment parameters as f32, with the white-balance gains worked out once.
#[derive(Debug, Clone, Copy)]
struct Params {
    exposure: f32,
    brightness: f32,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
    saturation: f32,
    vibrance: f32,
    gains: [f32; 3],
    /// Step 1 changes linear light (exposure or white balance).
    linear: bool,
    /// Steps 2-4 have anything to do.
    cross: bool,
}

impl Params {
    fn of(r: &Recipe) -> Params {
        let f = |v: f64| v as f32;
        let gains = wb_gains(f(r.warmth), f(r.tint));
        Params {
            exposure: f(r.exposure),
            brightness: f(r.brightness),
            contrast: f(r.contrast),
            highlights: f(r.highlights),
            shadows: f(r.shadows),
            whites: f(r.whites),
            blacks: f(r.blacks),
            saturation: f(r.saturation),
            vibrance: f(r.vibrance),
            gains,
            linear: r.exposure != 0.0 || r.warmth != 0.0 || r.tint != 0.0,
            cross: r.highlights != 0.0 || r.shadows != 0.0 || r.whites != 0.0 || r.blacks != 0.0 || r.saturation != 0.0 || r.vibrance != 0.0,
        }
    }

    /// Step 1 for one channel (unclamped).
    fn channel(&self, c: f32, ch: usize) -> f32 {
        let c = if self.linear {
            linear_to_srgb(srgb_to_linear(c) * (EXPOSURE_EV * self.exposure).exp2() * self.gains[ch])
        } else {
            c
        };
        let c = c * self.brightness.exp2();
        (c - 0.5) * (1.0 + self.contrast) + 0.5
    }

    /// Steps 2-4 (unclamped).
    fn cross(&self, mut p: [f32; 3]) -> [f32; 3] {
        if !self.cross {
            return p;
        }
        let luma = |p: &[f32; 3]| LUMA[0] * p[0] + LUMA[1] * p[1] + LUMA[2] * p[2];
        if self.highlights != 0.0 || self.shadows != 0.0 {
            let l = luma(&p).clamp(0.0, 1.0);
            let shadow = BUMP * l * (1.0 - l) * (1.0 - l);
            let highlight = BUMP * l * l * (1.0 - l);
            let d = TONE_RANGE * (self.shadows * shadow + self.highlights * highlight);
            for v in &mut p {
                *v += d;
            }
        }
        if self.whites != 0.0 || self.blacks != 0.0 {
            let b = -ENDS_RANGE * self.blacks;
            let w = 1.0 - ENDS_RANGE * self.whites;
            for v in &mut p {
                *v = (*v - b) / (w - b);
            }
        }
        if self.saturation != 0.0 || self.vibrance != 0.0 {
            let l = luma(&p);
            let max = p[0].max(p[1]).max(p[2]);
            let min = p[0].min(p[1]).min(p[2]);
            let s = (max - min).clamp(0.0, 1.0);
            let k = (1.0 + self.saturation) * (1.0 + self.vibrance * (1.0 - s));
            for v in &mut p {
                *v = l + (*v - l) * k;
            }
        }
        p
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub fn adjust_pixel(rgb: [u8; 3], r: &Recipe) -> [u8; 3] {
    let p = Params::of(r);
    let s = [0, 1, 2].map(|ch| p.channel(rgb[ch] as f32 / 255.0, ch));
    let o = p.cross(s);
    match curve_tables(r) {
        Some(t) => [0, 1, 2].map(|ch| to_u8(lookup(&t[ch], o[ch]))),
        None => o.map(to_u8),
    }
}

/// The recipe's curve tables, or None for unchanged curves.
fn curve_tables(r: &Recipe) -> Option<[Vec<f32>; 3]> {
    (!r.curve.is_identity()).then(|| r.curve.tables(TABLE))
}

/// Adjusts every pixel of `img` (the output: the vignette follows its frame) on up to `threads`
/// scoped threads. Alpha is kept.
pub fn adjust_image(img: &mut RgbaImage, r: &Recipe, threads: usize) {
    if !r.has_adjustments() {
        return;
    }
    let p = Params::of(r);
    // Step 1 is per channel: one table per channel, computed once.
    let lut: [Vec<f32>; 3] = [0, 1, 2].map(|ch| (0..256).map(|v| p.channel(v as f32 / 255.0, ch)).collect());
    // Without steps 2-4 the whole adjustment is a table of bytes.
    let vignette = r.vignette as f32;
    let curves = curve_tables(r);
    let curve = |ch: usize, v: f32| match &curves {
        Some(t) => lookup(&t[ch], v),
        None => v,
    };
    // Without steps 2-4 and the vignette the whole adjustment is a table of bytes (curves included).
    let lut8: Option<[Vec<u8>; 3]> =
        (!p.cross && vignette == 0.0).then(|| [0, 1, 2].map(|ch| lut[ch].iter().map(|&v| to_u8(curve(ch, v))).collect()));
    let curve = &curve;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return;
    }
    let (lut, lut8, p) = (&lut, &lut8, &p);
    // `row0`: the first row of `chunk` (chunks are whole rows).
    let run = move |row0: usize, chunk: &mut [u8]| match lut8 {
        Some(t) => {
            for px in chunk.chunks_exact_mut(4) {
                px[0] = t[0][px[0] as usize];
                px[1] = t[1][px[1] as usize];
                px[2] = t[2][px[2] as usize];
            }
        }
        None => {
            for (i, px) in chunk.chunks_exact_mut(4).enumerate() {
                let o = p.cross([lut[0][px[0] as usize], lut[1][px[1] as usize], lut[2][px[2] as usize]]);
                let o = [curve(0, o[0]), curve(1, o[1]), curve(2, o[2])];
                let o = if vignette != 0.0 {
                    // Pixel centres, as the preview samples them.
                    let (x, y) = (i % w, row0 + i / w);
                    let g = vignette_gain((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32, vignette);
                    o.map(|v| v.clamp(0.0, 1.0) * g)
                } else {
                    o
                };
                px[..3].copy_from_slice(&o.map(to_u8));
            }
        }
    };
    if threads <= 1 {
        run(0, img.as_mut());
        return;
    }
    let rows_per = h.div_ceil(threads);
    std::thread::scope(|s| {
        for (k, chunk) in img.as_mut().chunks_mut(rows_per * w * 4).enumerate() {
            s.spawn(move || run(k * rows_per, chunk));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../tests/shared/adjust-vectors.json");

    #[test]
    fn shared_adjust_vectors() {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        let rows = doc["adjust"].as_array().unwrap();
        assert!(rows.len() >= 20);
        for row in rows {
            let rgb: Vec<u8> = row["rgb"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u8).collect();
            let out: Vec<i32> = row["out"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i32).collect();
            let r: Recipe = serde_json::from_value(row["recipe"].clone()).unwrap();
            let got = adjust_pixel([rgb[0], rgb[1], rgb[2]], &r);
            for i in 0..3 {
                assert!((got[i] as i32 - out[i]).abs() <= 1, "{} {rgb:?} ch{i}: {got:?} vs {out:?}", row["recipe"]);
            }
        }
        // The constants the GLSL is built from (adjust.ts) are the ones here.
        let k = &doc["constants"];
        for (name, v) in [("exposureEv", EXPOSURE_EV), ("toneRange", TONE_RANGE), ("endsRange", ENDS_RANGE), ("tempStops", TEMP_STOPS), ("tintStops", TINT_STOPS)] {
            assert_eq!(k[name].as_f64().unwrap() as f32, v, "{name}");
        }
    }

    #[test]
    fn image_matches_pixel_and_keeps_alpha() {
        let recipes = [
            Recipe { brightness: 0.3, contrast: -0.2, saturation: 0.4, warmth: 0.5, ..Default::default() },
            Recipe { exposure: -0.4, warmth: 0.3, tint: -0.6, ..Default::default() },
            Recipe { highlights: -0.7, shadows: 0.6, whites: 0.2, blacks: -0.3, vibrance: 0.5, ..Default::default() },
        ];
        let orig = RgbaImage::from_fn(7, 5, |x, y| image::Rgba([(x * 30) as u8, (y * 50) as u8, 200, (x + y) as u8]));
        for r in &recipes {
            for threads in [1, 3] {
                let mut img = orig.clone();
                adjust_image(&mut img, r, threads);
                for (a, b) in img.pixels().zip(orig.pixels()) {
                    assert_eq!(a.0[..3], adjust_pixel([b[0], b[1], b[2]], r), "threads {threads} {r:?}");
                    assert_eq!(a[3], b[3]);
                }
            }
        }
    }

    #[test]
    fn white_balance_leaves_black_black_and_keeps_white_neutral_in_luminance() {
        for warmth in [-1.0, 1.0] {
            let r = Recipe { warmth, ..Default::default() };
            assert_eq!(adjust_pixel([0, 0, 0], &r), [0, 0, 0]);
            let g = wb_gains(warmth as f32, 0.0);
            let lum = LUMA[0] * g[0] + LUMA[1] * g[1] + LUMA[2] * g[2];
            assert!((lum - 1.0).abs() < 1e-6);
        }
        // Warmer: red up, blue down on a grey.
        let warm = adjust_pixel([128, 128, 128], &Recipe { warmth: 1.0, ..Default::default() });
        assert!(warm[0] > 128 && warm[2] < 128, "{warm:?}");
        // Tint +: magenta (green down).
        let tint = adjust_pixel([128, 128, 128], &Recipe { tint: 1.0, ..Default::default() });
        assert!(tint[1] < tint[0] && tint[1] < tint[2], "{tint:?}");
    }

    #[test]
    fn tone_masks_spare_the_ends() {
        let r = Recipe { highlights: -1.0, shadows: 1.0, ..Default::default() };
        assert_eq!(adjust_pixel([0, 0, 0], &r), [0, 0, 0]);
        assert_eq!(adjust_pixel([255, 255, 255], &r), [255, 255, 255]);
        let lifted = adjust_pixel([60, 60, 60], &Recipe { shadows: 1.0, ..Default::default() });
        assert!(lifted[0] > 80, "{lifted:?}");
        let recovered = adjust_pixel([210, 210, 210], &Recipe { highlights: -1.0, ..Default::default() });
        assert!(recovered[0] < 190, "{recovered:?}");
        // Blacks + lifts black; whites + clips earlier.
        assert!(adjust_pixel([0, 0, 0], &Recipe { blacks: 1.0, ..Default::default() })[0] > 25);
        assert_eq!(adjust_pixel([220, 220, 220], &Recipe { whites: 1.0, ..Default::default() }), [255, 255, 255]);
    }

    #[test]
    fn vibrance_favours_dull_colours() {
        let r = Recipe { vibrance: 1.0, ..Default::default() };
        let dull = adjust_pixel([140, 120, 110], &r);
        let vivid = adjust_pixel([250, 30, 20], &r);
        let spread = |p: [u8; 3]| p.iter().max().unwrap() - p.iter().min().unwrap();
        assert!(spread(dull) as f32 / 30.0 > 1.5, "{dull:?}");
        assert!((spread(vivid) as f32) / 230.0 < 1.15, "{vivid:?}");
    }

    #[test]
    fn vignette_follows_the_frame_and_spares_the_middle() {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        for row in doc["vignette"].as_array().unwrap() {
            let q: Vec<f32> = row["q"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
            let got = vignette_gain(q[0], q[1], row["amount"].as_f64().unwrap() as f32);
            let want = row["gain"].as_f64().unwrap() as f32;
            assert!((got - want).abs() < 1e-4, "{q:?}: {got} vs {want}");
        }
        assert_eq!(doc["constants"]["vignetteStops"].as_f64().unwrap() as f32, VIGNETTE_STOPS);
        assert_eq!(doc["constants"]["vignetteStart"].as_f64().unwrap() as f32, VIGNETTE_START);
        // On an image: the middle pixel unchanged, the corners darker, alpha kept, any threads.
        let r = Recipe { vignette: -1.0, ..Default::default() };
        let orig = RgbaImage::from_pixel(9, 7, image::Rgba([200, 150, 100, 77]));
        for threads in [1, 2, 4] {
            let mut img = orig.clone();
            adjust_image(&mut img, &r, threads);
            assert_eq!(img.get_pixel(4, 3).0, [200, 150, 100, 77]);
            let corner = img.get_pixel(0, 0);
            let g = vignette_gain(0.5 / 9.0, 0.5 / 7.0, -1.0);
            assert_eq!(corner.0, [(200.0 * g / 255.0 * 255.0f32).round() as u8, (150.0 * g).round() as u8, (100.0 * g).round() as u8, 77]);
            assert_eq!(img.get_pixel(8, 6), corner, "symmetric");
        }
    }

    #[test]
    fn curves_apply_after_the_sliders_on_every_path() {
        use crate::edit::curve::Curves;
        let curve = Curves { rgb: vec![[0.0, 0.0], [0.5, 0.7], [1.0, 1.0]], b: vec![[0.0, 0.1], [1.0, 0.9]], ..Curves::default() };
        let only = Recipe { curve: curve.clone(), ..Default::default() };
        assert!(only.has_adjustments());
        // Lifted mid-tones; blue lifted at black and lowered at white.
        let mid = adjust_pixel([128, 128, 128], &only);
        assert!(mid[0] > 160 && mid[0] == mid[1], "{mid:?}");
        assert_eq!(adjust_pixel([0, 0, 0], &only)[2], 26);
        assert_eq!(adjust_pixel([255, 255, 255], &only), [255, 255, 230]);
        let orig = RgbaImage::from_fn(6, 5, |x, y| image::Rgba([(x * 40) as u8, (y * 60) as u8, 90, 255]));
        for r in [only.clone(), Recipe { saturation: 0.3, curve: curve.clone(), ..Default::default() }] {
            for threads in [1, 3] {
                let mut img = orig.clone();
                adjust_image(&mut img, &r, threads);
                for (a, b) in img.pixels().zip(orig.pixels()) {
                    assert_eq!(a.0[..3], adjust_pixel([b[0], b[1], b[2]], &r), "threads {threads}");
                }
            }
        }
    }

    #[test]
    fn identity_lut_is_exact() {
        // Only cross-channel parameters set: step 1 must stay exact (no linear round trip).
        let r = Recipe { saturation: 1e-9, ..Default::default() };
        for v in [0u8, 1, 17, 128, 254, 255] {
            assert_eq!(adjust_pixel([v, v, v], &r), [v, v, v]);
        }
    }
}
