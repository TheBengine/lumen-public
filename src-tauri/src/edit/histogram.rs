//! The editor's histogram and Auto work on a small decode of the image (a "proxy"): rendered with
//! the same Rust code as a save (`render.rs`, so crop and light and colour count), then counted.
//! A few proxies stay in memory, so a slider drag only re-renders 512 px, never decodes again.
//! A wide-gamut proxy is converted to sRGB like the editor preview (`colour::show_in_srgb`), so
//! the histogram, the clipping warning and Auto agree with what the preview shows.

use super::recipe::{Mode, Rect, Recipe};
use super::render::render;
use crate::commands::lock;
use crate::error::MediaError;
use image::RgbaImage;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// The long edge of a proxy.
pub const PROXY_EDGE: u32 = 512;
/// Proxies kept (the current image and its neighbours).
const PROXY_CACHE: usize = 3;

/// A proxy is reused while the file keeps its size and modified time.
#[derive(Debug, Clone, PartialEq)]
struct ProxyKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

static PROXIES: Mutex<VecDeque<(ProxyKey, Arc<RgbaImage>)>> = Mutex::new(VecDeque::new());

/// The upright image at `path`, long edge at most [`PROXY_EDGE`], from the cache when it is current.
pub fn proxy(path: &Path) -> Result<Arc<RgbaImage>, MediaError> {
    let meta = std::fs::metadata(path)?;
    let key = ProxyKey { path: path.to_path_buf(), len: meta.len(), modified: meta.modified().ok() };
    {
        let mut cache = lock(&PROXIES);
        if let Some(i) = cache.iter().position(|(k, _)| *k == key) {
            let hit = cache.remove(i).expect("index from position");
            let img = hit.1.clone();
            cache.push_front(hit);
            return Ok(img);
        }
    }
    let mut img = crate::decode::decode_for_display(path, PROXY_EDGE)?;
    super::colour::show_in_srgb(path, &mut img);
    let img = Arc::new(img);
    let mut cache = lock(&PROXIES);
    cache.retain(|(k, _)| k.path != key.path);
    cache.push_front((key, img.clone()));
    cache.truncate(PROXY_CACHE);
    Ok(img)
}

/// 256 bins per channel and for Rec.709 luma, over the opaque pixels (alpha ≥ 128).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Histogram {
    pub r: Vec<u32>,
    pub g: Vec<u32>,
    pub b: Vec<u32>,
    pub l: Vec<u32>,
    /// Pixels counted.
    pub total: u32,
    /// Pixels with a channel at 255 (the preview's highlight clipping warning).
    pub clipped_high: u32,
    /// Pixels black in every channel (the shadow clipping warning).
    pub clipped_low: u32,
}

pub fn histogram_of(img: &RgbaImage) -> Histogram {
    let mut h = Histogram { r: vec![0; 256], g: vec![0; 256], b: vec![0; 256], l: vec![0; 256], total: 0, clipped_high: 0, clipped_low: 0 };
    for p in img.pixels() {
        if p[3] < 128 {
            continue;
        }
        h.r[p[0] as usize] += 1;
        h.g[p[1] as usize] += 1;
        h.b[p[2] as usize] += 1;
        let l = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
        h.l[(l.round() as usize).min(255)] += 1;
        h.total += 1;
        h.clipped_high += u32::from(p[0] == 255 || p[1] == 255 || p[2] == 255);
        h.clipped_low += u32::from(p[0] == 0 && p[1] == 0 && p[2] == 0);
    }
    h
}

/// The recipe as the histogram sees it: the picture inside the crop (Fit borders and margins
/// are not part of the photo, so they are left out).
fn histogram_recipe(recipe: &Recipe) -> Recipe {
    match recipe.mode {
        Mode::Crop => Recipe { margin: 0.0, ..recipe.clone() },
        Mode::Fit => Recipe { mode: Mode::Crop, crop: Rect::default(), margin: 0.0, ..recipe.clone() },
    }
}

/// The histogram of `src` (a proxy) edited by `recipe`.
pub fn histogram_for(src: &RgbaImage, recipe: &Recipe, threads: usize) -> Result<Histogram, MediaError> {
    let out = render(src, &histogram_recipe(recipe), threads)?;
    Ok(histogram_of(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn counts_opaque_pixels_per_channel_and_luma() {
        let mut img = RgbaImage::from_pixel(4, 2, Rgba([255, 0, 10, 255]));
        img.put_pixel(0, 0, Rgba([1, 2, 3, 0]));
        let h = histogram_of(&img);
        assert_eq!(h.total, 7);
        assert_eq!((h.r[255], h.g[0], h.b[10]), (7, 7, 7));
        assert_eq!(h.l[55], 7); // 0.2126·255 + 0.0722·10 = 54.9
        assert_eq!(h.r.iter().sum::<u32>(), 7);
        assert_eq!((h.clipped_high, h.clipped_low), (7, 0));
        let black = histogram_of(&RgbaImage::from_pixel(2, 2, Rgba([0, 0, 0, 255])));
        assert_eq!((black.clipped_high, black.clipped_low), (0, 4));
    }

    #[test]
    fn follows_the_recipe_and_ignores_fit_borders() {
        let src = RgbaImage::from_fn(40, 20, |x, _| if x < 20 { Rgba([0, 0, 0, 255]) } else { Rgba([255, 255, 255, 255]) });
        let all = histogram_for(&src, &Recipe::default(), 1).unwrap();
        assert_eq!((all.l[0], all.l[255]), (400, 400));
        // Only the right half: all white.
        let right = Recipe { crop: Rect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 }, ..Recipe::default() };
        let h = histogram_for(&src, &right, 1).unwrap();
        assert_eq!((h.l[0], h.l[255]), (0, 400));
        // Fit on a square with a margin adds black borders, which are not counted.
        let fit = Recipe {
            mode: Mode::Fit,
            aspect: super::super::recipe::Aspect::Ratio { w: 1, h: 1 },
            margin: 0.2,
            ..Recipe::default()
        };
        let h = histogram_for(&src, &fit, 1).unwrap();
        assert_eq!((h.l[0], h.l[255], h.total), (400, 400, 800));
        // Light and colour count: a darker exposure empties the top bin.
        let dark = histogram_for(&src, &Recipe { exposure: -0.5, ..Recipe::default() }, 2).unwrap();
        assert_eq!(dark.l[255], 0);
    }

    #[test]
    fn proxy_is_cached_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        RgbaImage::from_pixel(1200, 600, Rgba([10, 20, 30, 255])).save(&p).unwrap();
        let a = proxy(&p).unwrap();
        assert_eq!(a.dimensions(), (512, 256));
        assert!(Arc::ptr_eq(&a, &proxy(&p).unwrap()));
        // A different size, so the file length changes even when the modified time does not.
        RgbaImage::from_fn(600, 1300, |x, y| Rgba([(x % 256) as u8, (y % 256) as u8, 30, 255])).save(&p).unwrap();
        let b = proxy(&p).unwrap();
        assert_eq!(b.dimensions(), (236, 512));
    }

    #[test]
    fn a_wide_gamut_proxy_is_in_srgb_like_the_preview() {
        use crate::edit::encode::{encode, EncodeMeta, OutputFormat};
        use crate::edit::metadata::{embed, SourceMeta};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p3.png");
        let png = encode(&RgbaImage::from_pixel(8, 8, Rgba([200, 100, 80, 255])), OutputFormat::Png, 90, &EncodeMeta::default()).unwrap();
        let meta = SourceMeta { icc: Some(moxcms::ColorProfile::new_display_p3().encode().unwrap()), ..SourceMeta::default() };
        std::fs::write(&p, embed(png, OutputFormat::Png, &meta).unwrap()).unwrap();
        // The preview's numbers (see protocol's wide-gamut test), so clipping and Auto agree with it.
        assert!(proxy(&p).unwrap().get_pixel(4, 4)[0] > 210, "{:?}", proxy(&p).unwrap().get_pixel(4, 4));
    }
}
