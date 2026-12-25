//! "Auto": light and white balance worked out from a small decode of the image, in the
//! recipe's own units (see `adjust.rs`), so applying it is one ordinary recipe change.
//!
//! - White balance: grey world over the pixels between the 5th and 95th luminance percentiles
//!   (no clipped highlights, no deep shadows), in linear light, turned into temperature and tint.
//! - Exposure: moves the median luminance toward 0.45 (sRGB), at 70 % strength, ignoring the
//!   first third of a stop either way (a normal picture keeps its exposure).
//! - Whites / blacks: the 99.9th and 0.1th percentiles (after the exposure) become the end points.
//! - Highlights / shadows: pulled in when more than a tenth of the pixels sit near the top or bottom.
//!
//! Every value is clamped well inside −1..1, so Auto never makes a picture extreme.

use super::adjust::{linear_to_srgb, srgb_to_linear, ENDS_RANGE, EXPOSURE_EV, TEMP_STOPS, TINT_STOPS};
use image::RgbaImage;
use serde::Serialize;

const MEDIAN_TARGET: f32 = 0.45;
const EXPOSURE_STRENGTH: f32 = 0.7;
const MAX_EXPOSURE: f32 = 0.6;
const MAX_WB: f32 = 0.6;
const MAX_ENDS: f32 = 0.8;
/// Stops of median offset that Auto leaves alone.
const EXPOSURE_DEADBAND: f32 = 1.0 / 3.0;
/// Share of the pixels in the top or bottom 8 % that counts as normal.
const CROWD_BASE: f32 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AutoAdjust {
    pub exposure: f64,
    pub contrast: f64,
    pub highlights: f64,
    pub shadows: f64,
    pub whites: f64,
    pub blacks: f64,
    /// Temperature (the recipe's `warmth`).
    pub warmth: f64,
    pub tint: f64,
}

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Value at fraction `q` (0..1) of a 256-bin histogram with `total` entries, in 0..1.
fn percentile(hist: &[u32; 256], total: u64, q: f64) -> f32 {
    let want = (q * total as f64).ceil().max(1.0) as u64;
    let mut seen = 0u64;
    for (i, &n) in hist.iter().enumerate() {
        seen += n as u64;
        if seen >= want {
            return i as f32 / 255.0;
        }
    }
    1.0
}

fn round2(v: f32) -> f64 {
    ((v * 100.0).round() / 100.0) as f64
}

/// Auto values for `img` (opaque pixels only; an image with none gets all zeros).
pub fn auto_from_pixels(img: &RgbaImage) -> AutoAdjust {
    let lin: Vec<f32> = (0..256).map(|v| srgb_to_linear(v as f32 / 255.0)).collect();
    let mut hist = [0u32; 256];
    let mut total = 0u64;
    for p in img.pixels() {
        if p[3] < 128 {
            continue;
        }
        let l = LUMA[0] * p[0] as f32 + LUMA[1] * p[1] as f32 + LUMA[2] * p[2] as f32;
        hist[(l.round() as usize).min(255)] += 1;
        total += 1;
    }
    if total == 0 {
        return AutoAdjust::default();
    }

    // White balance from the mid-tones.
    let (lo, hi) = (percentile(&hist, total, 0.05), percentile(&hist, total, 0.95));
    let mut sum = [0f64; 3];
    let mut n = 0u64;
    for p in img.pixels() {
        if p[3] < 128 {
            continue;
        }
        let l = (LUMA[0] * p[0] as f32 + LUMA[1] * p[1] as f32 + LUMA[2] * p[2] as f32) / 255.0;
        if l < lo || l > hi {
            continue;
        }
        for c in 0..3 {
            sum[c] += lin[p[c] as usize] as f64;
        }
        n += 1;
    }
    let (mut warmth, mut tint) = (0.0f32, 0.0f32);
    if n > 0 && sum.iter().all(|&s| s > 1e-6) {
        let [r, g, b] = sum.map(|s| (s / n as f64) as f32);
        // gR / gB = 2^(2·TEMP·t) should equal b / r; gG / √(gR·gB) = 2^(−TINT·tint) should equal √(r·b) / g.
        warmth = ((b / r).log2() / (2.0 * TEMP_STOPS)).clamp(-MAX_WB, MAX_WB);
        tint = (-((r * b).sqrt() / g).log2() / TINT_STOPS).clamp(-MAX_WB, MAX_WB);
    }

    // Exposure toward a mid-grey median.
    let median = percentile(&hist, total, 0.5).max(1.0 / 255.0);
    let off = (srgb_to_linear(MEDIAN_TARGET) / srgb_to_linear(median)).log2();
    let ev = off.signum() * (off.abs() - EXPOSURE_DEADBAND).max(0.0) * EXPOSURE_STRENGTH;
    let exposure = (ev / EXPOSURE_EV).clamp(-MAX_EXPOSURE, MAX_EXPOSURE);
    let gain = (EXPOSURE_EV * exposure).exp2();
    let exposed = |v: f32| linear_to_srgb(srgb_to_linear(v) * gain).min(1.0);

    // End points after the exposure.
    let black = exposed(percentile(&hist, total, 0.001));
    let white = exposed(percentile(&hist, total, 0.999));
    let whites = ((1.0 - white) / ENDS_RANGE).clamp(-MAX_ENDS, MAX_ENDS);
    let blacks = (-black / ENDS_RANGE).clamp(-MAX_ENDS, MAX_ENDS);

    // Crowded ends: recover highlights, open shadows.
    let share = |from: f32, to: f32| {
        let n: u64 = (0..256).filter(|&i| (from..=to).contains(&exposed(i as f32 / 255.0))).map(|i| hist[i] as u64).sum();
        n as f32 / total as f32
    };
    let highlights = -((share(0.92, 1.0) - CROWD_BASE).max(0.0) * 4.0).min(0.5);
    let shadows = ((share(0.0, 0.08) - CROWD_BASE).max(0.0) * 3.0).min(0.5);

    // A flat picture gets a little contrast (the end points already stretch it).
    let spread = exposed(hi) - exposed(lo);
    let contrast = if spread < 0.35 { 0.15 } else { 0.0 };

    AutoAdjust {
        exposure: round2(exposure),
        contrast: round2(contrast),
        highlights: round2(highlights),
        shadows: round2(shadows),
        whites: round2(whites),
        blacks: round2(blacks),
        warmth: round2(warmth),
        tint: round2(tint),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::adjust::adjust_image;
    use crate::edit::recipe::Recipe;
    use image::Rgba;

    /// A grey ramp (all tones) multiplied by a colour cast.
    fn ramp(cast: [f32; 3], scale: f32) -> RgbaImage {
        RgbaImage::from_fn(256, 64, |x, _| {
            let v = (x as f32 / 255.0 * scale).min(1.0);
            let c = |k: f32| (linear_to_srgb(srgb_to_linear(v) * k).clamp(0.0, 1.0) * 255.0).round() as u8;
            Rgba([c(cast[0]), c(cast[1]), c(cast[2]), 255])
        })
    }

    fn apply(img: &RgbaImage, a: &AutoAdjust) -> RgbaImage {
        let r = Recipe {
            exposure: a.exposure,
            contrast: a.contrast,
            highlights: a.highlights,
            shadows: a.shadows,
            whites: a.whites,
            blacks: a.blacks,
            warmth: a.warmth,
            tint: a.tint,
            ..Recipe::default()
        };
        r.validate().unwrap();
        let mut out = img.clone();
        adjust_image(&mut out, &r, 1);
        out
    }

    fn mean_rgb(img: &RgbaImage) -> [f32; 3] {
        let mut s = [0f32; 3];
        for p in img.pixels() {
            for c in 0..3 {
                s[c] += p[c] as f32;
            }
        }
        s.map(|v| v / img.pixels().len() as f32)
    }

    #[test]
    fn blue_cast_is_warmed_and_green_cast_gets_magenta() {
        let blue = auto_from_pixels(&ramp([0.8, 0.9, 1.25], 1.0));
        assert!(blue.warmth > 0.15, "{blue:?}");
        let fixed = mean_rgb(&apply(&ramp([0.8, 0.9, 1.25], 1.0), &blue));
        let before = mean_rgb(&ramp([0.8, 0.9, 1.25], 1.0));
        assert!((fixed[2] - fixed[0]).abs() < (before[2] - before[0]).abs() / 2.0, "{before:?} -> {fixed:?}");
        let green = auto_from_pixels(&ramp([1.0, 1.3, 1.0], 1.0));
        assert!(green.tint > 0.15, "{green:?}");
        let orange = auto_from_pixels(&ramp([1.3, 1.0, 0.7], 1.0));
        assert!(orange.warmth < -0.15, "{orange:?}");
    }

    #[test]
    fn neutral_full_range_image_is_left_alone() {
        let a = auto_from_pixels(&ramp([1.0, 1.0, 1.0], 1.0));
        assert!(a.warmth.abs() <= 0.02 && a.tint.abs() <= 0.02, "{a:?}");
        assert!(a.whites.abs() <= 0.1 && a.blacks.abs() <= 0.1, "{a:?}");
    }

    #[test]
    fn dark_image_is_brightened_and_stretched() {
        // Tones only up to 40 % of the range.
        let dark = ramp([1.0, 1.0, 1.0], 0.4);
        let a = auto_from_pixels(&dark);
        assert!(a.exposure > 0.2, "{a:?}");
        let out = apply(&dark, &a);
        let before = mean_rgb(&dark)[1];
        let after = mean_rgb(&out)[1];
        assert!(after > before * 1.4, "{before} -> {after}");
        // Bright image goes the other way.
        let bright = RgbaImage::from_fn(64, 64, |x, _| {
            let v = 200 + (x as u8 % 56);
            Rgba([v, v, v, 255])
        });
        assert!(auto_from_pixels(&bright).exposure < -0.1);
    }

    #[test]
    fn values_stay_inside_the_recipe_range_and_transparent_pixels_do_not_count() {
        let extreme = RgbaImage::from_pixel(32, 32, Rgba([0, 0, 255, 255]));
        let a = auto_from_pixels(&extreme);
        for v in [a.exposure, a.contrast, a.highlights, a.shadows, a.whites, a.blacks, a.warmth, a.tint] {
            assert!(v.is_finite() && (-1.0..=1.0).contains(&v), "{a:?}");
        }
        assert_eq!(auto_from_pixels(&RgbaImage::new(8, 8)), AutoAdjust::default());
        let mut mixed = ramp([1.0, 1.0, 1.0], 1.0);
        let n = auto_from_pixels(&mixed);
        for p in mixed.pixels_mut().take(4000) {
            *p = Rgba([0, 0, 255, 0]);
        }
        let m = auto_from_pixels(&mixed);
        assert!((m.warmth - n.warmth).abs() < 0.05, "{n:?} vs {m:?}");
    }
}
