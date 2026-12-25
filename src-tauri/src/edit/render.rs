//! Full-resolution render of a recipe onto a decoded image (the saved file's pixels).
//!
//! Matrix-exact recipes (rotate/flip/crop on whole pixels) copy pixels with integer index math.
//! Everything else is a Catmull-Rom (a = -0.5) warp on premultiplied RGBA in f32. In Crop mode taps
//! clamp to the edge; in Fit mode taps outside the source are dropped, the remaining weights are
//! renormalised, and the coverage (product of the in-source weight sums per axis) blends the result
//! over the fill, so the image edge is anti-aliased against the margin.

use super::adjust::adjust_image;
use super::geometry::geometry;
use super::recipe::{Fill, Mode, Recipe};
use crate::decode::check_dimensions;
use crate::error::MediaError;
use fast_image_resize::{
    images::{Image, ImageRef},
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
};
use image::{imageops, RgbaImage};

/// What lies outside the image in Fit mode.
#[derive(Clone, Copy)]
enum Margin<'a> {
    /// Opaque black, composited during the warp.
    Black,
    /// The blur fill, composited during the warp.
    Fill(&'a RgbaImage),
    /// Transparent, with the image coverage of each pixel recorded (0..=255) so the adjusted
    /// image can be composited over black afterwards.
    Layer,
}

impl Margin<'_> {
    fn pixel(self, x: u32, y: u32) -> [u8; 4] {
        match self {
            Margin::Black => [0, 0, 0, 255],
            Margin::Fill(f) => f.get_pixel(x, y).0,
            Margin::Layer => [0, 0, 0, 0],
        }
    }
}

/// Renders `recipe` onto `src` on up to `threads` scoped threads ([`super::available_threads`]
/// for a render that has the machine to itself).
///
/// Adjustments apply to the image and to a blur fill, never to black margins: with Fit + Black
/// the image is rendered over a transparent margin, adjusted, then composited over pure black.
pub fn render(src: &RgbaImage, recipe: &Recipe, threads: usize) -> Result<RgbaImage, MediaError> {
    recipe.validate()?;
    let (sw, sh) = src.dimensions();
    check_dimensions(sw as u64, sh as u64)?;
    let g = geometry(recipe, sw, sh);
    check_dimensions(g.width as u64, g.height as u64)?;
    let fit = recipe.mode == Mode::Fit;
    let blur = (fit && recipe.fill == Fill::Blur).then(|| blur_fill(src, recipe, g.width, g.height, threads));
    let margin = match &blur {
        Some(f) => Margin::Fill(f),
        None if fit && recipe.has_adjustments() => Margin::Layer,
        None => Margin::Black,
    };
    let mut out = RgbaImage::new(g.width, g.height);
    let w = g.width as usize;
    let mut coverage = matches!(margin, Margin::Layer).then(|| vec![0u8; w * g.height as usize]);
    let cov = coverage.as_deref_mut();
    match exact_matrix(&g.matrix) {
        Some(m) => par_rows(&mut out, cov, threads, |y, row, c| copy_row(src, &m, fit, margin, y, row, c, w)),
        None => par_rows(&mut out, cov, threads, |y, row, c| warp_row(src, &g.matrix, fit, margin, y, row, c, w)),
    }
    adjust_image(&mut out, recipe, threads);
    if let Some(c) = &coverage {
        over_black(&mut out, c);
    }
    Ok(out)
}

/// Composites a layer (alpha = coverage x image alpha) over opaque black, where `coverage` is the
/// image's share of each pixel. A transparent pixel inside the image stays transparent, as it does
/// when black is composited during the warp.
fn over_black(out: &mut RgbaImage, coverage: &[u8]) {
    for (px, &c) in out.pixels_mut().zip(coverage) {
        let a = px.0[3] as f32;
        let total = a + (255 - c) as f32;
        if total <= 0.0 {
            px.0 = [0, 0, 0, 0];
            continue;
        }
        for v in &mut px.0[..3] {
            *v = (*v as f32 * a / total).round().clamp(0.0, 255.0) as u8;
        }
        px.0[3] = total.round().clamp(0.0, 255.0) as u8;
    }
}

type RowFn<'a> = dyn Fn(u32, &mut [u8], Option<&mut [u8]>) + Sync + 'a;

/// Runs `f(y, row, coverage_row)` over every output row on up to `threads` scoped threads (inline
/// for one). `coverage`, when given, has one byte per output pixel.
fn par_rows(out: &mut RgbaImage, coverage: Option<&mut [u8]>, threads: usize, f: impl Fn(u32, &mut [u8], Option<&mut [u8]>) + Sync) {
    let (w, h) = (out.width() as usize, out.height() as usize);
    if w == 0 || h == 0 {
        return;
    }
    let rows_per = h.div_ceil(threads.max(1)).max(1);
    let f: &RowFn = &f;
    let run = move |i: usize, chunk: &mut [u8], mut cov: Option<&mut [u8]>| {
        for (j, row) in chunk.chunks_exact_mut(w * 4).enumerate() {
            let c = cov.as_deref_mut().map(|c| &mut c[j * w..(j + 1) * w]);
            f((i * rows_per + j) as u32, row, c);
        }
    };
    if threads <= 1 {
        run(0, out.as_mut(), coverage);
        return;
    }
    let mut covs: Vec<Option<&mut [u8]>> = match coverage {
        Some(c) => c.chunks_mut(rows_per * w).map(Some).collect(),
        None => Vec::new(),
    };
    std::thread::scope(|s| {
        for (i, chunk) in out.as_mut().chunks_mut(rows_per * w * 4).enumerate() {
            let cov = covs.get_mut(i).and_then(Option::take);
            s.spawn(move || run(i, chunk, cov));
        }
    });
}

/// Integer matrix when every linear entry is in {0, ±1} (one per row) and translations are integral.
fn exact_matrix(m: &[f64; 6]) -> Option<[i64; 6]> {
    let mut o = [0i64; 6];
    for (i, v) in m.iter().enumerate() {
        let r = v.round();
        if (v - r).abs() > 1e-9 || (i % 3 != 2 && r.abs() > 1.0) {
            return None;
        }
        o[i] = r as i64;
    }
    let one_per_row = |a: i64, b: i64| (a != 0) != (b != 0);
    (one_per_row(o[0], o[1]) && one_per_row(o[3], o[4])).then_some(o)
}

#[allow(clippy::too_many_arguments)]
fn copy_row(src: &RgbaImage, m: &[i64; 6], fit: bool, margin: Margin, y: u32, row: &mut [u8], mut cov: Option<&mut [u8]>, w: usize) {
    let (sw, sh) = (src.width() as i64, src.height() as i64);
    let raw = src.as_raw();
    for x in 0..w {
        let (px, py) = (2 * x as i64 + 1, 2 * y as i64 + 1); // pixel centre, doubled
        let sx = (m[0] * px + m[1] * py + 2 * m[2]).div_euclid(2);
        let sy = (m[3] * px + m[4] * py + 2 * m[5]).div_euclid(2);
        let inside = (0..sw).contains(&sx) && (0..sh).contains(&sy);
        let o = &mut row[x * 4..x * 4 + 4];
        if inside || !fit {
            let i = ((sy.clamp(0, sh - 1) * sw + sx.clamp(0, sw - 1)) * 4) as usize;
            o.copy_from_slice(&raw[i..i + 4]);
        } else {
            o.copy_from_slice(&margin.pixel(x as u32, y));
        }
        if let Some(c) = cov.as_deref_mut() {
            c[x] = if inside || !fit { 255 } else { 0 };
        }
    }
}

fn cr_weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ]
}

/// Tap indices and weights along one axis; `fit` drops out-of-range taps instead of clamping.
/// Returns (indices, weights, sum of weights kept).
fn axis(pos: f64, len: i64, fit: bool) -> ([i64; 4], [f32; 4], f32) {
    let f = pos - 0.5;
    let base = f.floor();
    let mut wts = cr_weights((f - base) as f32);
    let mut idx = [0i64; 4];
    let mut kept = 0.0;
    for k in 0..4 {
        let i = base as i64 - 1 + k as i64;
        if fit && !(0..len).contains(&i) {
            wts[k] = 0.0;
        } else {
            kept += wts[k];
        }
        idx[k] = i.clamp(0, len - 1);
    }
    (idx, wts, kept)
}

#[allow(clippy::too_many_arguments)]
fn warp_row(src: &RgbaImage, m: &[f64; 6], fit: bool, margin: Margin, y: u32, row: &mut [u8], mut cov_row: Option<&mut [u8]>, w: usize) {
    let (sw, sh) = (src.width() as i64, src.height() as i64);
    let raw = src.as_raw();
    let py = y as f64 + 0.5;
    for x in 0..w {
        let px = x as f64 + 0.5;
        let (sx, sy) = (m[0] * px + m[1] * py + m[2], m[3] * px + m[4] * py + m[5]);
        let (xi, xw, xk) = axis(sx, sw, fit);
        let (yi, yw, yk) = axis(sy, sh, fit);
        let o = &mut row[x * 4..x * 4 + 4];
        let kept = xk * yk;
        if fit && kept <= 1e-6 {
            o.copy_from_slice(&margin.pixel(x as u32, y));
            if let Some(c) = cov_row.as_deref_mut() {
                c[x] = 0;
            }
            continue;
        }
        let mut acc = [0f32; 4]; // premultiplied, 0..255 scale
        for (j, &yy) in yi.iter().enumerate() {
            for (i, &xx) in xi.iter().enumerate() {
                let wt = xw[i] * yw[j];
                if wt == 0.0 {
                    continue;
                }
                let p = ((yy * sw + xx) * 4) as usize;
                let a = raw[p + 3] as f32;
                let k = wt * a / 255.0;
                acc[0] += k * raw[p] as f32;
                acc[1] += k * raw[p + 1] as f32;
                acc[2] += k * raw[p + 2] as f32;
                acc[3] += wt * a;
            }
        }
        let (norm, cov) = if fit { (1.0 / kept, xk.clamp(0.0, 1.0) * yk.clamp(0.0, 1.0)) } else { (1.0, 1.0) };
        if let Some(c) = cov_row.as_deref_mut() {
            c[x] = (cov * 255.0).round() as u8;
        }
        let acc = acc.map(|v| v * norm);
        let a = if cov < 1.0 {
            let f = margin.pixel(x as u32, y).map(|v| v as f32);
            let inv = 1.0 - cov;
            [cov * acc[0] + inv * f[0], cov * acc[1] + inv * f[1], cov * acc[2] + inv * f[2], cov * acc[3] + inv * f[3]]
        } else {
            acc
        };
        let alpha = a[3].clamp(0.0, 255.0);
        if alpha <= 0.0 {
            o.copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let un = 255.0 / alpha;
        for c in 0..3 {
            o[c] = (a[c] * un).round().clamp(0.0, 255.0) as u8;
        }
        o[3] = alpha.round() as u8;
    }
}

fn resized(img: &RgbaImage, w: u32, h: u32, filter: FilterType) -> RgbaImage {
    let src = ImageRef::new(img.width(), img.height(), img.as_raw(), PixelType::U8x4).expect("rgba buffer matches size");
    let mut dst = Image::new(w, h, PixelType::U8x4);
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    Resizer::new().resize(&src, &mut dst, &opts).expect("same pixel type");
    RgbaImage::from_raw(w, h, dst.into_vec()).expect("resized buffer matches size")
}

/// Margin fill for Fit mode: the oriented, straightened image scaled to cover the canvas (edges
/// extended), Gaussian blur with sigma = 2 % of the canvas long edge, darkened to 85 %, opaque.
/// `src` is the unrotated source; only rotate, flips and straighten are read from `recipe`. The
/// source is downscaled first and everything else happens on a 1/8-size canvas, then upscaled
/// bilinearly, so the cost is independent of the output resolution.
pub fn blur_fill(src: &RgbaImage, recipe: &Recipe, width: u32, height: u32, threads: usize) -> RgbaImage {
    let (sw, sh) = src.dimensions();
    let (ow, oh) = if matches!(recipe.rotate, 90 | 270) { (sh, sw) } else { (sw, sh) };
    let (tw, th) = (((width as f64 / 8.0).round() as u32).max(1), ((height as f64 / 8.0).round() as u32).max(1));
    // Cover scale of the oriented image over the small canvas (never upscale the source).
    let scale = (tw as f64 / ow as f64).max(th as f64 / oh as f64).min(1.0);
    let dim = |v: u32| ((v as f64 * scale).round() as u32).max(1);
    let mut small = resized(src, dim(sw), dim(sh), FilterType::Bilinear);
    small = match recipe.rotate {
        90 => imageops::rotate90(&small),
        180 => imageops::rotate180(&small),
        270 => imageops::rotate270(&small),
        _ => small,
    };
    if recipe.flip_h {
        imageops::flip_horizontal_in_place(&mut small);
    }
    if recipe.flip_v {
        imageops::flip_vertical_in_place(&mut small);
    }
    // Canvas centre -> oriented centre, then the straighten rotation; Crop-style clamping extends the edges.
    let (sin, cos) = recipe.straighten.to_radians().sin_cos();
    let (cx, cy) = (small.width() as f64 / 2.0, small.height() as f64 / 2.0);
    let (kx, ky) = (tw as f64 / 2.0, th as f64 / 2.0);
    let m = [cos, sin, cx - cos * kx - sin * ky, -sin, cos, cy + sin * kx - cos * ky];
    let mut canvas = RgbaImage::new(tw, th);
    par_rows(&mut canvas, None, threads, |y, row, _| warp_row(&small, &m, false, Margin::Black, y, row, None, tw as usize));
    let sigma = (0.02 * width.max(height) as f64 / 8.0).max(0.5) as f32;
    let blurred = imageops::fast_blur(&canvas, sigma);
    let mut big = resized(&blurred, width, height, FilterType::Bilinear);
    for p in big.pixels_mut() {
        for c in &mut p.0[..3] {
            *c = (*c as f32 * 0.85).round() as u8;
        }
        p.0[3] = 255;
    }
    big
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::decode_full;
    use crate::edit::adjust::adjust_pixel;
    use crate::edit::recipe::{Aspect, Fill, Mode, Rect};
    use image::{imageops, Rgba};
    use std::path::PathBuf;

    /// More than one thread, so the scoped-thread split is exercised.
    const T: usize = 3;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit").join(name)
    }

    /// Deterministic detailed image.
    fn noise(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            let v = x.wrapping_mul(2654435761).wrapping_add(y.wrapping_mul(40503)) ^ (x * y);
            Rgba([(v >> 3) as u8, (v >> 11) as u8, (v >> 19) as u8, 255])
        })
    }

    const RED: Rgba<u8> = Rgba([255, 0, 0, 255]);
    const GREEN: Rgba<u8> = Rgba([0, 255, 0, 255]);
    const BLUE: Rgba<u8> = Rgba([0, 0, 255, 255]);
    const YELLOW: Rgba<u8> = Rgba([255, 255, 0, 255]);

    /// Four colored quadrants; if `patch` > 0 a flat square of that half-size sits in the middle.
    fn quadrants(w: u32, h: u32, patch: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            if patch > 0 && x.abs_diff(w / 2) < patch && y.abs_diff(h / 2) < patch {
                return Rgba([100, 150, 200, 255]);
            }
            match (x < w / 2, y < h / 2) {
                (true, true) => RED,
                (false, true) => GREEN,
                (true, false) => BLUE,
                (false, false) => YELLOW,
            }
        })
    }

    #[test]
    fn identity_is_exact() {
        let src = noise(37, 23);
        assert_eq!(render(&src, &Recipe::default(), T).unwrap(), src);
        assert_eq!(render(&src, &Recipe::default(), 1).unwrap(), src);
    }

    #[test]
    fn rotate90_is_exact_rotation() {
        let src = noise(37, 23);
        let r = Recipe { rotate: 90, ..Recipe::default() };
        assert_eq!(render(&src, &r, T).unwrap(), imageops::rotate90(&src));
    }

    #[test]
    fn crop_is_exact_subimage() {
        let src = noise(40, 30);
        let r = Recipe { crop: Rect { x: 0.25, y: 0.5, w: 0.5, h: 0.5 }, ..Recipe::default() };
        let want = imageops::crop_imm(&src, 10, 15, 20, 15).to_image();
        assert_eq!(render(&src, &r, T).unwrap(), want);
    }

    #[test]
    fn fractional_crop_is_an_exact_subimage() {
        // x = 0.1234 of 40 px is 4.936 px: snapped to 5, so pixels are copied, not resampled.
        let src = noise(40, 30);
        let r = Recipe { crop: Rect { x: 0.1234, y: 0.2, w: 0.5, h: 0.5 }, ..Recipe::default() };
        let g = geometry(&r, 40, 30);
        assert!(exact_matrix(&g.matrix).is_some(), "{:?}", g.matrix);
        let want = imageops::crop_imm(&src, 5, 6, 20, 15).to_image();
        assert_eq!(render(&src, &r, T).unwrap(), want);
        // Rotated and flipped too.
        let r = Recipe { rotate: 270, flip_h: true, ..r };
        assert!(exact_matrix(&geometry(&r, 40, 30).matrix).is_some());
    }

    #[test]
    fn fit_with_odd_parity_copies_pixels() {
        // 41 px wide in a 1:1 canvas of 41: the vertical offset is (30 - 41) / 2 = -5, not -5.5.
        let src = noise(41, 30);
        let r = Recipe { mode: Mode::Fit, aspect: Aspect::Ratio { w: 1, h: 1 }, ..Recipe::default() };
        let g = geometry(&r, 41, 30);
        assert!(exact_matrix(&g.matrix).is_some(), "{:?}", g.matrix);
        let out = render(&src, &r, T).unwrap();
        assert_eq!(out.dimensions(), (41, 41));
        assert_eq!(out.get_pixel(7, 5), src.get_pixel(7, 0));
        assert_eq!(*out.get_pixel(0, 4), Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn fit_black_has_black_margins() {
        let mut src = noise(30, 40);
        for y in 17..23 {
            for x in 12..18 {
                src.put_pixel(x, y, Rgba([90, 60, 30, 255]));
            }
        }
        let r = Recipe {
            mode: Mode::Fit,
            aspect: Aspect::Ratio { w: 16, h: 9 },
            margin: 0.1,
            ..Recipe::default()
        };
        // Conventions: Bw=30, Bh=40, M=4 -> 38x48 -> 16:9 canvas 85x48.
        let out = render(&src, &r, T).unwrap();
        assert_eq!(out.dimensions(), (85, 48));
        assert_eq!(*out.get_pixel(0, 0), Rgba([0, 0, 0, 255]));
        assert_eq!(*out.get_pixel(84, 47), Rgba([0, 0, 0, 255]));
        let c = out.get_pixel(42, 24).0;
        for (g, e) in c.iter().zip([90u8, 60, 30, 255]) {
            assert!(g.abs_diff(e) <= 1, "{c:?}");
        }
    }

    #[test]
    fn fit_black_edge_band_is_not_tinted_under_adjustments() {
        let src = RgbaImage::from_pixel(40, 30, Rgba([128, 128, 128, 255]));
        let r = Recipe {
            mode: Mode::Fit,
            aspect: Aspect::Ratio { w: 16, h: 9 },
            margin: 0.1,
            straighten: 7.0,
            contrast: -0.5,
            warmth: 1.0,
            ..Recipe::default()
        };
        let plain = render(&src, &Recipe { contrast: 0.0, warmth: 0.0, ..r.clone() }, T).unwrap();
        let out = render(&src, &r, T).unwrap();
        let full = adjust_pixel([128, 128, 128], &r);
        let mut partial = 0;
        for (p, q) in out.pixels().zip(plain.pixels()) {
            // Uniform grey over black: the plain render is 128 x coverage.
            let cov = q.0[0] as f32 / 128.0;
            if cov > 0.0 && cov < 0.95 {
                partial += 1;
            }
            for (c, f) in full.iter().enumerate() {
                let want = *f as f32 * cov;
                assert!((p.0[c] as f32 - want).abs() <= 2.5, "ch {c}: got {:?}, want {want} (cov {cov})", p.0);
            }
            assert_eq!(p.0[3], 255);
        }
        assert!(partial > 20, "test must exercise fractional coverage, saw {partial}");
    }

    #[test]
    fn fit_black_margins_stay_black_under_adjustments() {
        let src = noise(30, 40);
        let adjusted = Recipe {
            mode: Mode::Fit,
            aspect: Aspect::Ratio { w: 16, h: 9 },
            margin: 0.1,
            contrast: -0.5,
            warmth: 1.0,
            ..Recipe::default()
        };
        // Exact matrix (copy path) and a straightened warp (anti-aliased edge) alike.
        for straighten in [0.0, 5.0] {
            let r = Recipe { straighten, ..adjusted.clone() };
            for threads in [1, T] {
                let out = render(&src, &r, threads).unwrap();
                assert_eq!(*out.get_pixel(0, 0), Rgba([0, 0, 0, 255]), "straighten {straighten}");
                assert_eq!(*out.get_pixel(out.width() - 1, out.height() - 1), Rgba([0, 0, 0, 255]));
                assert!(out.pixels().all(|p| p.0[3] == 255));
                // The image itself is adjusted as before.
                let (cx, cy) = (out.width() / 2, out.height() / 2);
                let plain = render(&src, &Recipe { contrast: 0.0, warmth: 0.0, ..r.clone() }, threads).unwrap();
                let p = plain.get_pixel(cx, cy).0;
                let want = adjust_pixel([p[0], p[1], p[2]], &r);
                let got = out.get_pixel(cx, cy).0;
                for (g, e) in got.iter().zip(want) {
                    assert!(g.abs_diff(e) <= 1, "{got:?} vs {want:?}");
                }
            }
        }
    }

    #[test]
    fn fit_black_without_adjustments_is_unchanged_and_keeps_transparency() {
        // Transparent source pixels inside the image stay transparent in both margin paths.
        let mut src = noise(20, 20);
        src.put_pixel(10, 10, Rgba([5, 5, 5, 0]));
        let base = Recipe { mode: Mode::Fit, aspect: Aspect::Ratio { w: 2, h: 1 }, ..Recipe::default() };
        let out = render(&src, &base, T).unwrap();
        let x0 = (out.width() - 20) / 2;
        assert_eq!(out.get_pixel(x0 + 10, 10).0[3], 0);
        let adj = render(&src, &Recipe { brightness: 0.5, ..base }, T).unwrap();
        assert_eq!(adj.get_pixel(x0 + 10, 10).0[3], 0);
        assert_eq!(*adj.get_pixel(0, 0), Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn fit_blur_fills_margins_with_darkened_source() {
        let src = quadrants(30, 40, 0);
        let r = Recipe {
            mode: Mode::Fit,
            fill: Fill::Blur,
            aspect: Aspect::Ratio { w: 16, h: 9 },
            ..Recipe::default()
        };
        let out = render(&src, &r, T).unwrap();
        let m = out.get_pixel(1, 24).0; // left margin: not black, darkened (<= 0.85 * 255)
        assert!(m[3] == 255 && m[..3].iter().any(|&v| v > 20) && m[..3].iter().all(|&v| v <= 217), "{m:?}");
    }

    #[test]
    fn blur_fill_follows_straighten() {
        // White above, black below a horizontal edge through the centre. Turning the image 20 deg
        // clockwise lowers the edge on the right: the left probe (below the tilted edge) is dark,
        // the right probe (above it) is light. Unstraightened, both probes would match.
        let src = RgbaImage::from_fn(40, 40, |_, y| if y < 20 { Rgba([255; 4]) } else { Rgba([0, 0, 0, 255]) });
        let at = |deg: f64| {
            let r = Recipe { straighten: deg, ..Recipe::default() };
            let f = blur_fill(&src, &r, 80, 80, T);
            (f.get_pixel(8, 40).0[0] as i32, f.get_pixel(72, 40).0[0] as i32)
        };
        let (l0, r0) = at(0.0);
        assert!((l0 - r0).abs() <= 4, "{l0} {r0}");
        let (l, r) = at(20.0);
        assert!(r - l > 100, "left {l}, right {r}");
    }

    #[test]
    fn straighten_keeps_center_color() {
        let src = quadrants(60, 60, 5);
        let r = Recipe { straighten: 10.0, ..Recipe::default() };
        let out = render(&src, &r, T).unwrap();
        let c = out.get_pixel(out.width() / 2, out.height() / 2).0;
        for (g, e) in c.iter().zip([100u8, 150, 200, 255]) {
            assert!(g.abs_diff(e) <= 2, "{c:?}");
        }
        assert!(out.pixels().all(|p| p.0[3] == 255), "crop mode must stay opaque");
    }

    #[test]
    fn straighten_stays_in_source_gamut() {
        // Hard checkerboard of two colors: Catmull-Rom rings, the clamp must hold it in 0..=255
        // and the constrained crop must not reach outside the source (opaque output).
        let src = RgbaImage::from_fn(60, 60, |x, y| if (x / 6 + y / 6) % 2 == 0 { RED } else { BLUE });
        let out = render(&src, &Recipe { straighten: 10.0, ..Recipe::default() }, T).unwrap();
        assert!(out.pixels().all(|p| p.0[3] == 255));
        // Green is absent from the source and Catmull-Rom is per channel: it must stay 0.
        assert!(out.pixels().all(|p| p.0[1] == 0));
    }

    #[test]
    fn orient6_crop_matches_upright() {
        let (full, orientation) = decode_full(&fixture("orient6.jpg")).unwrap();
        assert_eq!(orientation, 6);
        assert_eq!(full.dimensions(), (48, 64));
        // Stored TL red, TR green, BL blue, BR yellow; rotated clockwise: blue|red over yellow|green.
        let near = |p: &Rgba<u8>, e: Rgba<u8>| p.0.iter().zip(e.0).all(|(a, b)| a.abs_diff(b) <= 40);
        assert!(near(full.get_pixel(5, 5), BLUE));
        assert!(near(full.get_pixel(42, 5), RED));
        assert!(near(full.get_pixel(5, 58), YELLOW));
        assert!(near(full.get_pixel(42, 58), GREEN));
        let r = Recipe { crop: Rect { x: 0.0, y: 0.0, w: 0.5, h: 0.5 }, ..Recipe::default() };
        let out = render(&full, &r, T).unwrap();
        assert_eq!(out, imageops::crop_imm(&full, 0, 0, 24, 32).to_image());
    }

    fn golden_recipe() -> Recipe {
        Recipe {
            rotate: 90,
            straighten: 7.0,
            crop: Rect { x: 0.1, y: 0.1, w: 0.7, h: 0.6 },
            brightness: 0.3,
            saturation: -0.4,
            ..Recipe::default()
        }
    }

    #[test]
    fn golden_render() {
        let src = image::open(fixture("golden-src.png")).unwrap().into_rgba8();
        let want = image::open(fixture("golden-out.png")).unwrap().into_rgba8();
        let got = render(&src, &golden_recipe(), T).unwrap();
        assert_eq!(got.dimensions(), want.dimensions());
        let worst = got.as_raw().iter().zip(want.as_raw()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 2, "max channel diff {worst}");
    }

    #[test]
    fn invalid_recipe_is_rejected() {
        let src = noise(8, 8);
        assert!(render(&src, &Recipe { rotate: 45, ..Recipe::default() }, T).is_err());
    }

    /// One-off generator for orient6.jpg and golden-src.png; run with `--ignored`.
    #[test]
    #[ignore]
    fn regenerate_fixtures() {
        use image::codecs::jpeg::JpegEncoder;
        use image::ExtendedColorType;
        let q = quadrants(64, 48, 0);
        let rgb: Vec<u8> = q.pixels().flat_map(|p| [p.0[0], p.0[1], p.0[2]]).collect();
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 95).encode(&rgb, 64, 48, ExtendedColorType::Rgb8).unwrap();
        // Minimal big-endian TIFF with one IFD entry: Orientation (0x0112) SHORT = 6.
        let mut payload = b"Exif\0\0MM\0\x2a\0\0\0\x08".to_vec();
        payload.extend_from_slice(&[0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&jpeg[2..]);
        std::fs::create_dir_all(fixture("")).unwrap();
        std::fs::write(fixture("orient6.jpg"), out).unwrap();

        let src = RgbaImage::from_fn(96, 64, |x, y| {
            let (fx, fy) = (x as f32 / 95.0, y as f32 / 63.0);
            let mut p = [(fx * 255.0) as u8, (fy * 255.0) as u8, (255.0 - fx * 200.0) as u8, 255];
            let (dx, dy) = (x as f32 - 30.0, y as f32 - 24.0);
            if dx * dx + dy * dy < 100.0 {
                p = [240, 40, 40, 255];
            }
            if (60..84).contains(&x) && (10..34).contains(&y) {
                p = [20, 200, 60, 255];
            }
            if (x + y) % 16 < 2 && y > 40 {
                p = [250, 250, 250, 255];
            }
            if (8..88).contains(&x) && y == 50 {
                p = [0, 0, 0, 255];
            }
            Rgba(p)
        });
        src.save(fixture("golden-src.png")).unwrap();
    }

    #[test]
    #[ignore]
    fn regenerate_golden() {
        let src = image::open(fixture("golden-src.png")).unwrap().into_rgba8();
        render(&src, &golden_recipe(), T).unwrap().save(fixture("golden-out.png")).unwrap();
    }

    /// Timing probe: cargo test --release time_render -- --ignored --nocapture
    #[test]
    #[ignore]
    fn time_render() {
        let src = noise(6000, 4000);
        let r = Recipe {
            straighten: 3.0,
            crop: Rect { x: 0.1, y: 0.1, w: 0.8, h: 0.8 },
            brightness: 0.2,
            saturation: 0.2,
            ..Recipe::default()
        };
        let t = std::time::Instant::now();
        let out = render(&src, &r, crate::edit::available_threads()).unwrap();
        println!("render {}x{} in {:?}", out.width(), out.height(), t.elapsed());
    }
}
