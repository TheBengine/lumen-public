//! The info panel's histogram: red, green, blue and brightness counts of a photo, made from a
//! small decode (the long edge at most 512 px, as thumbnails are made) and handed to the panel as
//! ready SVG paths, so the web side only draws them. No Tauri dependency.

use std::path::Path;

use image::RgbaImage;
use serde::Serialize;

use crate::error::MediaError;

/// Long edge of the picture the counts are taken from.
const EDGE: u32 = 512;
/// Height of the drawing (its width is 256, one column per value).
pub(crate) const HEIGHT: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Histogram {
    /// Closed SVG area paths in a 256 x 64 box, one per channel.
    pub red: String,
    pub green: String,
    pub blue: String,
    pub luma: String,
    /// Share of pixels at pure black / pure white (any channel), in tenths of a percent.
    pub shadows_clipped: u32,
    pub highlights_clipped: u32,
}

/// Counts of the 256 values per channel (red, green, blue, Rec. 709 brightness); transparent
/// pixels are left out.
pub(crate) fn counts(img: &RgbaImage) -> ([[u32; 256]; 4], u64, u64, u64) {
    let mut c = [[0u32; 256]; 4];
    let (mut n, mut black, mut white) = (0u64, 0u64, 0u64);
    for p in img.as_raw().chunks_exact(4) {
        if p[3] == 0 {
            continue;
        }
        n += 1;
        c[0][p[0] as usize] += 1;
        c[1][p[1] as usize] += 1;
        c[2][p[2] as usize] += 1;
        let y = (2126 * p[0] as u32 + 7152 * p[1] as u32 + 722 * p[2] as u32 + 5000) / 10000;
        c[3][y.min(255) as usize] += 1;
        if p[0] == 0 && p[1] == 0 && p[2] == 0 {
            black += 1;
        }
        if p[0] == 255 || p[1] == 255 || p[2] == 255 {
            white += 1;
        }
    }
    (c, n, black, white)
}

/// One channel as an area: heights relative to `peak` (clipped at the top).
pub(crate) fn area(bins: &[u32; 256], peak: u32) -> String {
    let h = HEIGHT as f64;
    let mut d = format!("M0 {HEIGHT}");
    for (x, &v) in bins.iter().enumerate() {
        let y = if peak == 0 { h } else { h - (v as f64 / peak as f64).min(1.0) * h };
        d.push_str(&format!("L{x} {:.1}L{} {:.1}", y, x + 1, y));
    }
    d.push_str(&format!("L256 {HEIGHT}Z"));
    d
}

/// The histogram of `img`. The scale ignores the two end values (clipped shadows and highlights
/// would otherwise flatten everything else) and is shared by all channels.
pub(crate) fn of_image(img: &RgbaImage) -> Histogram {
    let (c, n, black, white) = counts(img);
    let peak = c.iter().flat_map(|b| b[1..255].iter()).copied().max().unwrap_or(0).max(1);
    let tenths = |k: u64| (k * 1000 + n / 2).checked_div(n).unwrap_or(0) as u32;
    Histogram {
        red: area(&c[0], peak),
        green: area(&c[1], peak),
        blue: area(&c[2], peak),
        luma: area(&c[3], peak),
        shadows_clipped: tenths(black),
        highlights_clipped: tenths(white),
    }
}

/// The histogram of the image at `path` as it is shown (orientation applied).
pub fn histogram(path: &Path) -> Result<Histogram, MediaError> {
    Ok(of_image(&crate::decode::decode_thumbnail(path, EDGE)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn counts_channels_brightness_and_clipping() {
        let mut img = RgbaImage::from_pixel(4, 1, Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, Rgba([0, 0, 0, 255]));
        img.put_pixel(2, 0, Rgba([128, 128, 128, 255]));
        img.put_pixel(3, 0, Rgba([10, 10, 10, 0])); // transparent: not counted
        let (c, n, black, white) = counts(&img);
        assert_eq!((n, black, white), (3, 1, 1));
        assert_eq!((c[0][255], c[0][0], c[0][128]), (1, 1, 1));
        assert_eq!(c[1][0], 2);
        assert_eq!(c[3][128], 1);
        assert_eq!(c[3][54], 1); // pure red is dark: 0.2126 * 255
        let h = of_image(&img);
        assert_eq!((h.shadows_clipped, h.highlights_clipped), (333, 333));
    }

    #[test]
    fn areas_are_closed_and_scaled() {
        let mut bins = [0u32; 256];
        bins[10] = 5;
        bins[20] = 10;
        let d = area(&bins, 10);
        assert!(d.starts_with("M0 64") && d.ends_with("L256 64Z"));
        assert!(d.contains("L20 0.0L21 0.0"));
        assert!(d.contains("L10 32.0L11 32.0"));
        assert!(area(&[0; 256], 0).contains("L5 64.0"));
    }

    #[test]
    fn reads_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        RgbaImage::from_pixel(20, 10, Rgba([200, 100, 50, 255])).save(&p).unwrap();
        let h = histogram(&p).unwrap();
        assert!(h.red.contains("L200 0.0"));
        assert!(matches!(histogram(&dir.path().join("gone.png")), Err(MediaError::NotFound(_))));
    }
}
