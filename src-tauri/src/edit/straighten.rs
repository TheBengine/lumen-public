//! Auto straighten: finds how far the picture's horizons and uprights lean, from the edges of
//! its proxy (Scharr gradients, an angle histogram weighted by edge strength). Returns nothing
//! when no one angle stands out, so it never guesses on a picture without clear lines.

use image::RgbaImage;

/// Largest lean looked for, either way (degrees).
pub const MAX_LEAN: f64 = 15.0;
/// Histogram bin (degrees).
const BIN: f64 = 0.1;
/// Share of the edge weight within ±0.5° of the peak needed to trust it.
const MIN_PEAK_SHARE: f64 = 0.2;

/// How far the picture's lines lean, in degrees: positive when a horizon falls to the right (or
/// an upright leans right at its foot), measured on the pixels as they are. None when unclear.
pub fn lean(img: &RgbaImage) -> Option<f64> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 16 || h < 16 {
        return None;
    }
    let l: Vec<f32> = img.pixels().map(|p| 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32).collect();
    let at = |x: usize, y: usize| l[y * w + x];
    let n = (2.0 * MAX_LEAN / BIN).round() as usize + 1;
    let mut hist = vec![0f64; n];
    let mut mags = Vec::with_capacity(w * h);
    let mut edges = Vec::with_capacity(w * h);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            // Scharr: like Sobel, but its angles hold up away from the axes.
            let gx = 3.0 * (at(x + 1, y - 1) - at(x - 1, y - 1)) + 10.0 * (at(x + 1, y) - at(x - 1, y)) + 3.0 * (at(x + 1, y + 1) - at(x - 1, y + 1));
            let gy = 3.0 * (at(x - 1, y + 1) - at(x - 1, y - 1)) + 10.0 * (at(x, y + 1) - at(x, y - 1)) + 3.0 * (at(x + 1, y + 1) - at(x + 1, y - 1));
            let m = gx * gx + gy * gy;
            if m > 0.0 {
                mags.push(m);
                edges.push((gx, gy, m));
            }
        }
    }
    if edges.is_empty() {
        return None;
    }
    // The strongest tenth of the edges.
    let cut = {
        let k = (mags.len() * 9 / 10).min(mags.len() - 1);
        *mags.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
    };
    let mut total = 0.0;
    for (gx, gy, m) in edges {
        if m < cut {
            continue;
        }
        // The line runs across the gradient: direction (−gy, gx); fold to the nearest axis.
        let mut a = (gx as f64).atan2(-(gy as f64)).to_degrees();
        a = (a + 45.0).rem_euclid(90.0) - 45.0;
        if a.abs() > MAX_LEAN {
            continue;
        }
        let wgt = (m as f64).sqrt();
        hist[((a + MAX_LEAN) / BIN).round() as usize] += wgt;
        total += wgt;
    }
    if total <= 0.0 {
        return None;
    }
    // Smooth over ±0.5° and take the peak.
    let r = (0.5 / BIN).round() as usize;
    let window = |i: usize| i.saturating_sub(r)..(i + r + 1).min(n);
    let smooth: Vec<f64> = (0..n).map(|i| window(i).map(|j| hist[j]).sum()).collect();
    let peak = (0..n).max_by(|&a, &b| smooth[a].total_cmp(&smooth[b]))?;
    if smooth[peak] / total < MIN_PEAK_SHARE {
        return None;
    }
    // The mean over ±2°: quantised edges cluster just off the true angle, the mean does not.
    let wide = (2.0 / BIN).round() as usize;
    let (sum, mass) = (peak.saturating_sub(wide)..(peak + wide + 1).min(n))
        .fold((0.0, 0.0), |(s, m), j| (s + hist[j] * (j as f64 * BIN - MAX_LEAN), m + hist[j]));
    Some(((sum / mass) * 10.0).round() / 10.0)
}

/// The straighten value that levels a picture whose pixels lean by `lean` degrees, for a recipe
/// with these flips (one flip mirrors the lean; rotating by 90° keeps it).
pub fn straighten_for(lean: f64, flip_h: bool, flip_v: bool) -> f64 {
    let s = if flip_h != flip_v { lean } else { -lean };
    // `+ 0.0` turns −0 into 0.
    s.clamp(-MAX_LEAN, MAX_LEAN) + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// Soft stripes (and a few uprights) leaning by `deg`: lines y = x·tan(deg) + c, falling to the
    /// right for positive `deg` (y points down).
    fn tilted(deg: f64, w: u32, h: u32) -> RgbaImage {
        let t = deg.to_radians();
        RgbaImage::from_fn(w, h, |x, y| {
            let (x, y) = (x as f64, y as f64);
            let across = y * t.cos() - x * t.sin();
            let along = x * t.cos() + y * t.sin();
            // Soft (anti-aliased) edges, as in a photo or its smoothly scaled proxy.
            let stripes = (std::f64::consts::TAU * across / 24.0).sin();
            let posts = (-((along / 97.0).rem_euclid(1.0) - 0.5).powi(2) * 400.0).exp();
            let v = (125.0 + 70.0 * stripes + 50.0 * posts).round() as u8;
            Rgba([v, v, v, 255])
        })
    }

    #[test]
    fn finds_the_lean_of_tilted_lines() {
        for deg in [3.0, -2.5, 7.0, 0.0] {
            let got = lean(&tilted(deg, 512, 384)).expect("clear lines");
            assert!((got - deg).abs() <= 0.3, "{deg}: {got}");
        }
    }

    #[test]
    fn nothing_clear_gives_none() {
        assert_eq!(lean(&RgbaImage::from_pixel(64, 64, Rgba([90, 90, 90, 255]))), None);
        // Noise: edges in every direction.
        let mut seed = 7u32;
        let noise = RgbaImage::from_fn(256, 256, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let v = (seed >> 24) as u8;
            Rgba([v, v, v, 255])
        });
        assert_eq!(lean(&noise), None);
        assert_eq!(lean(&RgbaImage::new(8, 8)), None);
    }

    #[test]
    fn the_straighten_levels_it_and_follows_flips() {
        assert_eq!(straighten_for(3.0, false, false), -3.0);
        assert_eq!(straighten_for(3.0, true, false), 3.0);
        assert_eq!(straighten_for(3.0, true, true), -3.0);
        assert_eq!(straighten_for(20.0, false, false), -15.0);
        assert_eq!(straighten_for(0.0, false, false).to_bits(), 0f64.to_bits());
    }
}
