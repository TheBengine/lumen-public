//! Colour management for the editor: a picture with a wide-gamut profile (Display P3 from
//! iPhones, Adobe RGB from cameras) is converted to sRGB before the WebView shows it, so it does
//! not look dull while being edited. The histogram proxy (histogram, clipping, Auto) is converted
//! the same way, so what they say matches the preview. Saved files are not converted: they keep
//! their own pixels and profile (`metadata.rs`). The viewer's previews are left as they are.

use crate::error::MediaError;
use image::{ImageDecoder, ImageFormat, RgbaImage};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Converts the editor's decode of `path` (`img`) to sRGB when the file has another RGB profile.
/// A profile that cannot be read or used is logged and the pixels stay as they are (the picture
/// still opens, only less exact).
pub fn show_in_srgb(path: &Path, img: &mut RgbaImage) {
    match display_profile(path) {
        Ok(Some(icc)) => {
            if let Err(e) = to_srgb(img, &icc) {
                eprintln!("lumen: {} shown without colour management: {e:?}", path.display());
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("lumen: read the colour profile of {}: {e:?}", path.display()),
    }
}

/// The ICC profile of `path`, read without decoding the picture or loading the whole file: the
/// JPEG segments before the first scan, the PNG or WebP header, the HEIC/AVIF frame's colour
/// context (WIC). GIF, BMP and JXL give none, as for a save (`metadata::read_meta`). The content
/// decides the format, as for the decode (`decode::sniff`).
pub fn display_profile(path: &Path) -> Result<Option<Vec<u8>>, MediaError> {
    let mut file = File::open(path)?;
    let mut head = [0u8; 32];
    let n = file.read(&mut head)?;
    let named = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let ext = crate::decode::sniff(&head[..n]).unwrap_or(named.as_str());
    let image_icc = |file: File, format: ImageFormat| -> Result<Option<Vec<u8>>, MediaError> {
        let err = |e: image::ImageError| MediaError::Decode(format!("colour profile: {e}"));
        let mut decoder = image::ImageReader::with_format(BufReader::new(file), format).into_decoder().map_err(err)?;
        decoder.icc_profile().map_err(err)
    };
    match ext {
        "jpg" | "jpeg" => {
            file.seek(SeekFrom::Start(0))?;
            jpeg_icc(&mut BufReader::new(file))
        }
        "png" | "webp" => {
            file.seek(SeekFrom::Start(0))?;
            image_icc(file, if ext == "png" { ImageFormat::Png } else { ImageFormat::WebP })
        }
        "heic" | "heif" | "avif" => {
            drop(file);
            crate::wic::icc_profile(path)
        }
        _ => Ok(None),
    }
}

/// The profile in a JPEG's APP2 `ICC_PROFILE` segments (in their sequence order), reading only
/// the segments before the first scan; other segments are skipped, not kept.
fn jpeg_icc(r: &mut impl Read) -> Result<Option<Vec<u8>>, MediaError> {
    const ICC_HEADER: &[u8] = b"ICC_PROFILE\0";
    let bad = |what: &str| MediaError::Decode(format!("JPEG: {what}"));
    let mut two = [0u8; 2];
    r.read_exact(&mut two)?;
    if two != [0xFF, 0xD8] {
        return Err(bad("no start of image"));
    }
    let mut chunks: Vec<(u8, Vec<u8>)> = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        r.read_exact(&mut byte)?;
        if byte[0] != 0xFF {
            return Err(bad("expected a marker"));
        }
        // Fill bytes (0xFF) may come before the marker code.
        while byte[0] == 0xFF {
            r.read_exact(&mut byte)?;
        }
        match byte[0] {
            // Start of scan or end of image: the profile comes before the first scan.
            0xDA | 0xD9 => break,
            // Markers without a length.
            0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        r.read_exact(&mut two)?;
        let len = u16::from_be_bytes(two) as usize;
        let body_len = len.checked_sub(2).ok_or_else(|| bad("segment length below 2"))?;
        if byte[0] == 0xE2 && body_len >= ICC_HEADER.len() + 2 {
            let mut body = vec![0u8; body_len];
            r.read_exact(&mut body)?;
            if let Some(rest) = body.strip_prefix(ICC_HEADER) {
                // rest[0]: this chunk's number (from 1), rest[1]: how many there are.
                chunks.push((rest[0], rest[2..].to_vec()));
            }
        } else {
            let skipped = std::io::copy(&mut r.by_ref().take(body_len as u64), &mut std::io::sink())?;
            if skipped != body_len as u64 {
                return Err(bad("cut off in a segment"));
            }
        }
    }
    if chunks.is_empty() {
        return Ok(None);
    }
    chunks.sort_by_key(|c| c.0);
    Ok(Some(chunks.into_iter().flat_map(|c| c.1).collect()))
}

/// Converts `img` (pixels in the colour space of `icc`) to sRGB in place. Returns false, and
/// leaves the pixels alone, when nothing needs doing: not an RGB profile, or one that maps colours
/// onto themselves (sRGB, however it is written).
pub fn to_srgb(img: &mut RgbaImage, icc: &[u8]) -> Result<bool, MediaError> {
    let src = ColorProfile::new_from_slice(icc).map_err(|e| MediaError::Decode(format!("colour profile: {e:?}")))?;
    if src.color_space != DataColorSpace::Rgb {
        return Ok(false);
    }
    let srgb = ColorProfile::new_srgb();
    let t = src
        .create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, TransformOptions::default())
        .map_err(|e| MediaError::Decode(format!("colour transform: {e:?}")))?;
    let run = |input: &[u8]| -> Result<Vec<u8>, MediaError> {
        let mut out = vec![0u8; input.len()];
        t.transform(input, &mut out).map_err(|e| MediaError::Decode(format!("colour transform: {e:?}")))?;
        Ok(out)
    };
    // An sRGB profile (however it is written) maps every colour onto itself: try a few first.
    let probe: Vec<u8> = (0..125u32).flat_map(|i| [(i % 5 * 63) as u8, (i / 5 % 5 * 63) as u8, (i / 25 * 63) as u8, 255]).collect();
    if run(&probe)?.iter().zip(&probe).all(|(a, b)| a.abs_diff(*b) <= 1) {
        return Ok(false);
    }
    let out = run(img.as_raw())?;
    img.copy_from_slice(&out);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn display_p3_red_becomes_a_stronger_srgb_red() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        // Pure P3 red is outside sRGB: it clips to full red with no green or blue.
        let mut img = RgbaImage::from_pixel(4, 2, Rgba([255, 0, 0, 200]));
        assert!(to_srgb(&mut img, &p3).unwrap());
        let p = img.get_pixel(0, 0);
        assert_eq!((p[0], p[3]), (255, 200), "{p:?}");
        assert!(p[1] < 10 && p[2] < 10, "{p:?}");
        // A P3 mid grey stays grey.
        let mut grey = RgbaImage::from_pixel(1, 1, Rgba([128, 128, 128, 255]));
        to_srgb(&mut grey, &p3).unwrap();
        let g = grey.get_pixel(0, 0);
        assert!(g[0].abs_diff(128) <= 2 && g[0].abs_diff(g[1]) <= 1 && g[1].abs_diff(g[2]) <= 1, "{g:?}");
        // A P3 muted colour gets more saturated in sRGB numbers.
        let mut c = RgbaImage::from_pixel(1, 1, Rgba([200, 100, 80, 255]));
        to_srgb(&mut c, &p3).unwrap();
        assert!(c.get_pixel(0, 0)[0] > 200, "{:?}", c.get_pixel(0, 0));
    }

    fn saved(dir: &Path, name: &str, format: crate::edit::encode::OutputFormat, icc: Option<Vec<u8>>) -> std::path::PathBuf {
        use crate::edit::encode::{encode, EncodeMeta};
        use crate::edit::metadata::{embed, SourceMeta};
        let img = RgbaImage::from_pixel(16, 16, Rgba([200, 100, 80, 255]));
        let bytes = encode(&img, format, 90, &EncodeMeta::default()).unwrap();
        let meta = SourceMeta { icc, ..SourceMeta::default() };
        let p = dir.join(name);
        std::fs::write(&p, embed(bytes, format, &meta).unwrap()).unwrap();
        p
    }

    #[test]
    fn the_profile_is_read_from_the_header() {
        use crate::edit::encode::OutputFormat;
        let dir = tempfile::tempdir().unwrap();
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        for (name, format) in [("a.jpg", OutputFormat::Jpeg), ("a.png", OutputFormat::Png), ("a.webp", OutputFormat::Webp)] {
            let with = saved(dir.path(), name, format, Some(p3.clone()));
            assert_eq!(display_profile(&with).unwrap(), Some(p3.clone()), "{name}");
            let without = saved(dir.path(), &format!("plain-{name}"), format, None);
            assert_eq!(display_profile(&without).unwrap(), None, "{name}");
        }
        // The content decides: a JPEG called .png.
        let jpeg = saved(dir.path(), "b.jpg", OutputFormat::Jpeg, Some(p3.clone()));
        let misnamed = dir.path().join("b.png");
        std::fs::rename(&jpeg, &misnamed).unwrap();
        assert_eq!(display_profile(&misnamed).unwrap(), Some(p3.clone()));
        // A profile too big for one JPEG segment comes back whole, in order.
        let mut big = p3.clone();
        big.extend((0..150_000u32).map(|i| (i % 251) as u8));
        let split = saved(dir.path(), "big.jpg", OutputFormat::Jpeg, Some(big.clone()));
        assert_eq!(display_profile(&split).unwrap(), Some(big));
        // A cut-off file is an error, not "no profile".
        let bytes = std::fs::read(dir.path().join("a.jpg")).unwrap();
        let cut = dir.path().join("cut.jpg");
        std::fs::write(&cut, &bytes[..40]).unwrap();
        assert!(display_profile(&cut).is_err());
    }

    #[test]
    fn show_in_srgb_converts_only_wide_gamut_files() {
        use crate::edit::encode::OutputFormat;
        let dir = tempfile::tempdir().unwrap();
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let orig = RgbaImage::from_pixel(2, 2, Rgba([200, 100, 80, 255]));
        let mut img = orig.clone();
        show_in_srgb(&saved(dir.path(), "p3.png", OutputFormat::Png, Some(p3)), &mut img);
        assert!(img.get_pixel(0, 0)[0] > 210, "{:?}", img.get_pixel(0, 0));
        let mut img = orig.clone();
        show_in_srgb(&saved(dir.path(), "plain.png", OutputFormat::Png, None), &mut img);
        assert_eq!(img, orig);
    }

    #[test]
    fn srgb_and_broken_profiles_are_left_alone() {
        let srgb = ColorProfile::new_srgb().encode().unwrap();
        let orig = RgbaImage::from_pixel(2, 2, Rgba([10, 200, 30, 255]));
        let mut img = orig.clone();
        assert!(!to_srgb(&mut img, &srgb).unwrap());
        assert_eq!(img, orig);
        assert!(to_srgb(&mut img, b"not a profile").is_err());
        assert_eq!(img, orig);
        let adobe = ColorProfile::new_adobe_rgb().encode().unwrap();
        assert!(to_srgb(&mut img, &adobe).unwrap());
    }
}
