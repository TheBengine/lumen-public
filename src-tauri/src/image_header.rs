//! Cheap facts about an image from its header only: the size it is shown at, the format its
//! content says (not its name), whether it may be transparent and whether it is animated. The
//! viewer sizes its picture from this, so zoom works in real pixels whichever source is loaded.
//! No Tauri dependency.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;

use crate::error::MediaError;
use crate::scan::{classify, MediaKind};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageHeader {
    /// As displayed: EXIF orientation applied where Lumen's decoder (and the webview) apply it.
    pub width: u32,
    pub height: u32,
    /// The format the content says, as one of Lumen's extensions ("jpg", "png", "heic", ...).
    pub format: String,
    /// The image may have transparent pixels (a checkerboard goes under it).
    pub alpha: bool,
    /// More than one frame (GIF, WebP, APNG): always shown by the webview itself.
    pub animated: bool,
    /// Pages of a multi-page TIFF (1 for everything else).
    pub pages: u32,
}

/// Stored size (before orientation) and the content's format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stored {
    pub w: u32,
    pub h: u32,
    pub format: &'static str,
    pub alpha: bool,
    pub animated: bool,
    pub pages: u32,
    /// The orientation a RAW file's preview is shown with (other formats: read when needed).
    pub orientation: Option<u32>,
}

/// Formats whose EXIF orientation Lumen's decoder applies (the HEIF/AVIF codec applies its own
/// irot/imir transform, jxl-oxide reports oriented sizes; EXIF there is informational).
pub(crate) fn applies_exif_orientation(format: &str) -> bool {
    matches!(format, "jpg" | "tif" | "raw")
}

/// The size an image is shown at.
pub(crate) fn displayed_size(format: &str, w: u32, h: u32, orientation: u32) -> (u32, u32) {
    if applies_exif_orientation(format) && (5..=8).contains(&orientation) {
        (h, w)
    } else {
        (w, h)
    }
}

/// The format of the file: its first bytes, else its extension. `NotFound` / `AccessDenied` when
/// it cannot be opened, `Unsupported` when it is no image Lumen knows.
pub(crate) fn format_of(path: &Path) -> Result<&'static str, MediaError> {
    // RAW files are TIFF or ISO-BMFF inside; their extension tells them apart.
    if let Some((MediaKind::Image, ext)) = classify(path) {
        if crate::raw_preview::is_raw(&ext) {
            std::fs::metadata(path)?;
            return Ok("raw");
        }
    }
    let mut head = [0u8; 32];
    let n = File::open(path)?.read(&mut head)?;
    if let Some(f) = crate::decode::sniff(&head[..n]) {
        return Ok(f);
    }
    let ext = match classify(path) {
        Some((MediaKind::Image, ext)) => ext,
        _ => {
            return Err(MediaError::Unsupported(
                path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default(),
            ))
        }
    };
    canonical(&ext).ok_or(MediaError::Unsupported(ext))
}

fn canonical(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "jpg" | "jpeg" | "jfif" | "jpe" => "jpg",
        "png" => "png",
        "webp" => "webp",
        "gif" => "gif",
        "bmp" => "bmp",
        "jxl" => "jxl",
        "heic" | "heif" => "heic",
        "avif" => "avif",
        "tif" | "tiff" => "tif",
        "ico" | "cur" => "ico",
        "dds" => "dds",
        "svg" | "svgz" => "svg",
        "psd" | "psb" => "psd",
        e if crate::raw_preview::is_raw(e) => "raw",
        _ => return None,
    })
}

/// Header read of page `page`: stored size, format, alpha and animation (GIF animation: see
/// `image_header`).
pub(crate) fn stored(path: &Path, page: u32) -> Result<Stored, MediaError> {
    let format = format_of(path)?;
    if page > 0 && format != "tif" {
        return Err(MediaError::NotFound(format!("page {} of a single-page image", page + 1)));
    }
    let err = |e: image::ImageError| MediaError::Decode(format!("{format} header: {e}"));
    let image_crate = |f: image::ImageFormat| -> Result<(u32, u32), MediaError> {
        let reader = BufReader::new(File::open(path)?);
        image::ImageReader::with_format(reader, f).into_dimensions().map_err(err)
    };
    let mut alpha = false;
    let mut animated = false;
    let mut pages = 1;
    let mut orientation = None;
    let (w, h) = match format {
        "jpg" => image_crate(image::ImageFormat::Jpeg)?,
        "png" => {
            let facts = png_facts(path)?;
            alpha = facts.alpha;
            animated = facts.animated;
            (facts.w, facts.h)
        }
        "webp" => {
            let facts = webp_flags(path)?;
            alpha = facts.0;
            animated = facts.1;
            image_crate(image::ImageFormat::WebP)?
        }
        "gif" => {
            // GIFs may carry a transparent colour; the webview always shows them itself, so
            // whether one is animated is only read for the viewer (see `image_header`).
            alpha = true;
            image_crate(image::ImageFormat::Gif)?
        }
        "bmp" => image_crate(image::ImageFormat::Bmp)?,
        "raw" => {
            let (w, h, o) = crate::raw_preview::header(path)?;
            orientation = Some(o);
            (w, h)
        }
        "jxl" => {
            let (w, h, a) = jxl_header(path)?;
            alpha = a;
            (w, h)
        }
        // Read from the file's boxes: WebView2 shows AVIF without the Windows AV1 codec, so its
        // size must not need that codec. Windows reads what this cannot (logged).
        "avif" => match crate::avif_header::avif_size(path) {
            Ok(s) => {
                alpha = s.alpha;
                (s.w, s.h)
            }
            Err(e) => {
                eprintln!("lumen: avif header of {} not read from its boxes ({e}); asking Windows", path.display());
                let f = crate::wic::frame_info(path, crate::wic::Pick::Index(0))?;
                alpha = f.alpha;
                (f.width, f.height)
            }
        },
        "heic" | "tif" | "ico" | "dds" => {
            use crate::wic::Pick;
            // An icon shows its largest size; a TIFF the asked page.
            let pick = match format {
                "ico" => Pick::Largest,
                _ => Pick::Index(page),
            };
            let f = crate::wic::frame_info(path, pick)?;
            alpha = f.alpha;
            if format == "tif" {
                pages = f.frames.max(1);
            }
            (f.width, f.height)
        }
        "svg" => {
            alpha = true;
            crate::vector::size(path)?
        }
        "psd" => {
            let h = crate::psd::header(path)?;
            let colour = match h.mode {
                1 => 1,
                4 => 4,
                _ => 3,
            };
            alpha = h.channels > colour;
            (h.width, h.height)
        }
        other => return Err(MediaError::Unsupported(other.to_string())),
    };
    Ok(Stored { w, h, format, alpha, animated, pages, orientation })
}

/// The header of page `page` (0 for anything but a multi-page TIFF).
pub fn image_header(path: &Path, page: u32) -> Result<ImageHeader, MediaError> {
    let s = stored(path, page)?;
    // A TIFF's orientation tag is read from its first page only (as the decoder does).
    let o = match s.orientation {
        Some(o) => o,
        None if applies_exif_orientation(s.format) && page == 0 => crate::decode::file_orientation(path),
        None => 1,
    };
    let (width, height) = displayed_size(s.format, s.w, s.h, o);
    let animated = if s.format == "gif" { crate::scan::is_animated_gif(path)? } else { s.animated };
    Ok(ImageHeader { width, height, format: s.format.to_string(), alpha: s.alpha, animated, pages: s.pages })
}

struct PngFacts {
    w: u32,
    h: u32,
    alpha: bool,
    animated: bool,
}

/// IHDR size and colour type, plus tRNS (transparency) and acTL (APNG) chunks before the image data.
fn png_facts(path: &Path) -> Result<PngFacts, MediaError> {
    let bad = |what: &str| MediaError::Decode(format!("png header: {what}"));
    let mut f = BufReader::new(File::open(path)?);
    let mut sig = [0u8; 8];
    f.read_exact(&mut sig).map_err(|_| bad("too short"))?;
    if &sig != b"\x89PNG\r\n\x1a\n" {
        return Err(bad("not a PNG"));
    }
    let mut facts = PngFacts { w: 0, h: 0, alpha: false, animated: false };
    // A real PNG has IHDR first and few chunks before IDAT; stop after a sane number.
    for i in 0..64 {
        let mut head = [0u8; 8];
        if f.read_exact(&mut head).is_err() {
            break;
        }
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
        let kind = [head[4], head[5], head[6], head[7]];
        match &kind {
            b"IHDR" => {
                let mut ihdr = [0u8; 13];
                f.read_exact(&mut ihdr).map_err(|_| bad("short IHDR"))?;
                facts.w = u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]);
                facts.h = u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]);
                // Colour types 4 (grey + alpha) and 6 (RGBA).
                facts.alpha |= matches!(ihdr[9], 4 | 6);
                f.seek(SeekFrom::Current(len as i64 - 13 + 4)).map_err(|_| bad("seek"))?;
                continue;
            }
            _ if i == 0 => return Err(bad("IHDR is not first")),
            b"tRNS" => facts.alpha = true,
            b"acTL" => facts.animated = true,
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        f.seek(SeekFrom::Current(len as i64 + 4)).map_err(|_| bad("seek"))?;
    }
    if facts.w == 0 || facts.h == 0 {
        return Err(bad("no size"));
    }
    Ok(facts)
}

/// (alpha, animated) from a WebP's first chunk: VP8X flags, or the VP8L alpha bit.
fn webp_flags(path: &Path) -> Result<(bool, bool), MediaError> {
    let mut head = [0u8; 30];
    let n = File::open(path)?.read(&mut head)?;
    let head = &head[..n];
    if head.len() < 16 || &head[..4] != b"RIFF" || &head[8..12] != b"WEBP" {
        return Err(MediaError::Decode("webp header: not a WebP".into()));
    }
    Ok(webp_flags_of(head))
}

fn webp_flags_of(head: &[u8]) -> (bool, bool) {
    match &head[12..16] {
        b"VP8X" if head.len() >= 21 => (head[20] & 0x10 != 0, head[20] & 0x02 != 0),
        // VP8L: 0x2F signature, then 14+14 bits of size and one alpha_is_used bit.
        b"VP8L" if head.len() >= 25 => (head[24] & 0x10 != 0, false),
        _ => (false, false),
    }
}

/// Reads only as much of a JXL file as its image header needs: oriented size and alpha.
fn jxl_header(path: &Path) -> Result<(u32, u32, bool), MediaError> {
    let img = jxl_init(path)?;
    let alpha = img.image_header().metadata.alpha().is_some();
    Ok((img.width(), img.height(), alpha))
}

/// A JXL image with its headers (and ICC) read, from as few bytes as they take.
pub(crate) fn jxl_init(path: &Path) -> Result<jxl_oxide::JxlImage, MediaError> {
    use jxl_oxide::{InitializeResult, JxlImage};
    let err = |e: &dyn std::fmt::Display| MediaError::Decode(format!("jxl header: {e}"));
    let mut file = File::open(path)?;
    let mut uninit = JxlImage::builder().build_uninit();
    let mut buf = vec![0u8; 16 * 1024];
    let mut valid = 0;
    // Headers are small; a file whose header is not done after 4 MB is not worth more reading.
    for _ in 0..256 {
        let n = file.read(&mut buf[valid..])?;
        if n == 0 {
            break;
        }
        valid += n;
        let used = uninit.feed_bytes(&buf[..valid]).map_err(|e| err(&e))?;
        buf.copy_within(used..valid, 0);
        valid -= used;
        match uninit.try_init().map_err(|e| err(&e))? {
            InitializeResult::NeedMoreData(u) => uninit = u,
            InitializeResult::Initialized(img) => return Ok(img),
        }
    }
    Err(MediaError::Decode("jxl header: incomplete".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
    }

    #[test]
    fn orientation_swaps_only_where_the_decoder_applies_it() {
        assert_eq!(displayed_size("jpg", 400, 300, 6), (300, 400));
        assert_eq!(displayed_size("jpg", 400, 300, 3), (400, 300));
        // A portrait iPhone HEIC: WIC reports the size after irot, EXIF 6 is informational.
        assert_eq!(displayed_size("heic", 3024, 4032, 6), (3024, 4032));
        assert_eq!(displayed_size("avif", 640, 480, 8), (640, 480));
        assert_eq!(displayed_size("jxl", 640, 480, 6), (640, 480));
        assert_eq!(displayed_size("png", 640, 480, 6), (640, 480));
    }

    #[test]
    fn content_decides_the_format() {
        let dir = tempfile::tempdir().unwrap();
        let avif_as_jpeg = dir.path().join("c.jpeg");
        std::fs::copy(fixture("sample.avif"), &avif_as_jpeg).unwrap();
        let h = image_header(&avif_as_jpeg, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str()), (640, 480, "avif"));
        let png_as_jpg = dir.path().join("p.jpg");
        RgbaImage::from_pixel(40, 20, Rgba([0, 0, 0, 255])).save_with_format(&png_as_jpg, image::ImageFormat::Png).unwrap();
        let h = image_header(&png_as_jpg, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.alpha), (40, 20, "png", true));
    }

    #[test]
    fn png_alpha_and_animation() {
        let dir = tempfile::tempdir().unwrap();
        let rgba = dir.path().join("a.png");
        RgbaImage::from_pixel(5, 4, Rgba([1, 2, 3, 4])).save(&rgba).unwrap();
        let s = stored(&rgba, 0).unwrap();
        assert_eq!((s.w, s.h, s.alpha, s.animated), (5, 4, true, false));
        let rgb = dir.path().join("b.png");
        image::RgbImage::from_pixel(7, 3, image::Rgb([1, 2, 3])).save(&rgb).unwrap();
        let s = stored(&rgb, 0).unwrap();
        assert_eq!((s.w, s.h, s.alpha), (7, 3, false));
        // An acTL chunk before IDAT marks an APNG.
        let mut bytes = std::fs::read(&rgb).unwrap();
        let at = 8 + 25; // signature + IHDR chunk
        let mut actl = vec![0, 0, 0, 8];
        actl.extend_from_slice(b"acTL");
        actl.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.splice(at..at, actl);
        let apng = dir.path().join("c.png");
        std::fs::write(&apng, bytes).unwrap();
        assert!(stored(&apng, 0).unwrap().animated);
        std::fs::write(dir.path().join("d.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(matches!(stored(&dir.path().join("d.png"), 0), Err(MediaError::Decode(_))));
    }

    #[test]
    fn webp_flags_from_the_first_chunk() {
        let mut vp8x = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        vp8x.extend_from_slice(&[0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(webp_flags_of(&vp8x), (true, true));
        vp8x[20] = 0x02;
        assert_eq!(webp_flags_of(&vp8x), (false, true));
        let mut vp8l = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        vp8l.extend_from_slice(&[0, 0, 0, 0x10]);
        assert_eq!(webp_flags_of(&vp8l), (true, false));
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("w.webp");
        RgbaImage::from_pixel(9, 6, Rgba([1, 2, 3, 100])).save(&f).unwrap();
        let h = image_header(&f, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.alpha, h.animated), (9, 6, "webp", true, false));
    }

    #[test]
    fn jpeg_orientation_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let f = fixture("edit").join("orient6.jpg");
        let h = image_header(&f, 0).unwrap();
        let s = stored(&f, 0).unwrap();
        assert_ne!(s.w, s.h);
        assert_eq!((h.width, h.height, h.format.as_str()), (s.h, s.w, "jpg"), "orientation 6 swaps");
        assert!(matches!(image_header(&dir.path().join("gone.jpg"), 0), Err(MediaError::NotFound(_))));
        let txt = dir.path().join("x.txt");
        std::fs::write(&txt, b"hello").unwrap();
        assert!(matches!(image_header(&txt, 0), Err(MediaError::Unsupported(_))));
        let junk = dir.path().join("junk.jpg");
        std::fs::write(&junk, b"not an image").unwrap();
        assert!(matches!(image_header(&junk, 0), Err(MediaError::Decode(_))));
    }

    #[test]
    fn avif_without_any_codec() {
        let h = image_header(&fixture("sample.avif"), 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.animated, h.pages), (640, 480, "avif", false, 1));
        // Boxes only, no image data Windows could decode: the header still reads.
        use crate::avif_header::tests::{file, ispe};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("boxes.avif");
        std::fs::write(&p, file(&[ispe(4000, 3000)], &[1])).unwrap();
        let h = image_header(&p, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str()), (4000, 3000, "avif"));
    }

    #[test]
    fn svg_and_psd_headers() {
        let dir = tempfile::tempdir().unwrap();
        let svg = dir.path().join("a.svg");
        std::fs::write(&svg, r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"/>"#).unwrap();
        let h = image_header(&svg, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.alpha), (40, 20, "svg", true));
        // A PSD named .png still is one (the content decides).
        let psd = dir.path().join("comp.png");
        std::fs::write(&psd, crate::psd::tests::psd(6, 4, 3, 3, true, 1)).unwrap();
        let h = image_header(&psd, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.alpha), (6, 4, "psd", false));
        assert_eq!(crate::decode::decode_thumbnail(&psd, 100).unwrap().dimensions(), (6, 4));
        // Thumbnails of vectors are drawn at the thumbnail's size.
        assert_eq!(crate::decode::decode_thumbnail(&svg, 480).unwrap().dimensions(), (480, 240));
    }

    #[test]
    fn raw_previews() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.arw");
        std::fs::write(&p, crate::raw_preview::tests::tiff_raw(8)).unwrap();
        let h = image_header(&p, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.alpha), (48, 64, "raw", false));
        assert!(matches!(image_header(&dir.path().join("gone.cr2"), 0), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn tiff_pages_and_icons() {
        let dir = tempfile::tempdir().unwrap();
        let tif = dir.path().join("scan.tif");
        std::fs::write(&tif, crate::wic::test_files::tiff(&[(8, 4, [1, 2, 3]), (5, 3, [1, 2, 3]), (2, 2, [1, 2, 3])], Some(6))).unwrap();
        let h = image_header(&tif, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.pages), (4, 8, "tif", 3), "page 1 is rotated by its tag");
        let h = image_header(&tif, 1).unwrap();
        assert_eq!((h.width, h.height, h.pages), (5, 3, 3));
        assert!(matches!(image_header(&tif, 3), Err(MediaError::NotFound(_))));
        let ico = dir.path().join("a.ico");
        std::fs::write(&ico, crate::wic::test_files::ico(&[16, 32])).unwrap();
        let h = image_header(&ico, 0).unwrap();
        assert_eq!((h.width, h.height, h.format.as_str(), h.alpha, h.pages), (32, 32, "ico", true, 1));
        assert!(matches!(image_header(&ico, 1), Err(MediaError::NotFound(_))));
    }
}
