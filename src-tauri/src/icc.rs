//! Colour profiles of the pictures Rust makes for the webview (viewer previews, thumbnails).
//!
//! Rust's decoders hand out the stored pixel values; a wide-gamut photo (an iPhone's Display P3
//! HEIC, an Adobe RGB JPEG from a camera) then looked dull once re-encoded without its profile.
//! The source's ICC profile is put into the JPEG or PNG Lumen makes, so WebView2 colour-manages it
//! exactly as it does the original file (to the screen's own profile, wide-gamut screens
//! included). No pixel is converted here, and an sRGB source gets no profile (nothing to manage).
//!
//! Only headers are read: JPEG segments up to the scan, PNG chunks up to the pixels, WebP chunks,
//! WIC's colour context (HEIC, AVIF, TIFF), a JXL header (the profile of what jxl-oxide renders),
//! and a RAW's embedded JPEG.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use image::ImageDecoder;

use crate::error::MediaError;

/// Largest profile accepted (real ones are a few hundred bytes to a few MB).
const MAX_ICC: usize = 16 * 1024 * 1024;
/// Payload of one JPEG APP2 ICC segment (65535 - 2 length bytes - 14 header bytes).
const APP2_CHUNK: usize = 65519;
const ICC_SIG: &[u8; 12] = b"ICC_PROFILE\0";

/// The profile to embed in a picture made from page `page` of `path`: `None` for sRGB, for no
/// profile, and for profiles that do not describe RGB pixels (grey or CMYK sources are decoded to
/// RGB, so their profile would not fit). Errors are logged; the picture is still made.
pub(crate) fn display_profile(path: &Path, page: u32) -> Option<Vec<u8>> {
    match source_profile(path, page) {
        Ok(Some(icc)) if usable(&icc) => Some(icc),
        Ok(_) => None,
        Err(e) => {
            eprintln!("lumen: could not read the colour profile of {}: {e}", path.display());
            None
        }
    }
}

/// The name of the file's colour profile, sRGB included ("sRGB IEC61966-2.1", "Display P3").
pub(crate) fn profile_name(path: &Path) -> Option<String> {
    match source_profile(path, 0) {
        Ok(Some(icc)) => description(&icc).filter(|d| !d.trim().is_empty()),
        Ok(None) => None,
        Err(e) => {
            eprintln!("lumen: could not read the colour profile of {}: {e}", path.display());
            None
        }
    }
}

fn source_profile(path: &Path, page: u32) -> Result<Option<Vec<u8>>, MediaError> {
    let format = crate::image_header::format_of(path)?;
    match format {
        "jpg" => jpeg_profile(&mut File::open(path)?, 0),
        "png" => {
            let mut d = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path)?)).map_err(decode_err)?;
            d.icc_profile().map_err(decode_err)
        }
        "webp" => {
            let mut d = image::codecs::webp::WebPDecoder::new(BufReader::new(File::open(path)?)).map_err(decode_err)?;
            d.icc_profile().map_err(decode_err)
        }
        // WIC reads the first frame's colour context; other TIFF pages keep theirs unknown.
        "heic" | "avif" | "tif" if page == 0 => crate::wic::icc_profile(path),
        "jxl" => Ok(Some(crate::image_header::jxl_init(path)?.rendered_icc())),
        "raw" => match crate::raw_preview::find(path) {
            Ok(found) => jpeg_profile(&mut File::open(path)?, found.offset),
            // Decoded by the Windows codec instead; it hands out sRGB.
            Err(_) => Ok(None),
        },
        _ => Ok(None),
    }
}

fn decode_err(e: image::ImageError) -> MediaError {
    MediaError::Decode(format!("colour profile: {e}"))
}

/// The ICC profile in the APP2 segments of the JPEG at `start` (chunks joined in their order).
fn jpeg_profile<R: Read + Seek>(r: &mut R, start: u64) -> Result<Option<Vec<u8>>, MediaError> {
    let mut b2 = [0u8; 2];
    r.seek(SeekFrom::Start(start))?;
    r.read_exact(&mut b2)?;
    if b2 != [0xff, 0xd8] {
        return Err(MediaError::Decode("colour profile: not a JPEG".into()));
    }
    let mut pos = start + 2;
    let mut chunks: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut total = 0usize;
    for _ in 0..512 {
        let mut m = [0u8; 4];
        r.seek(SeekFrom::Start(pos))?;
        if r.read_exact(&mut m).is_err() || m[0] != 0xff {
            break;
        }
        let marker = m[1];
        if marker == 0xff {
            pos += 1;
            continue;
        }
        // The scan (or the end) comes after every header segment.
        if marker == 0xda || marker == 0xd9 {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            pos += 2;
            continue;
        }
        let len = u16::from_be_bytes([m[2], m[3]]) as usize;
        if len < 2 {
            break;
        }
        if marker == 0xe2 && len >= 2 + 14 {
            let mut seg = vec![0u8; len - 2];
            r.read_exact(&mut seg)?;
            if &seg[..12] == ICC_SIG {
                total += seg.len() - 14;
                if total > MAX_ICC {
                    return Err(MediaError::Decode("colour profile: too large".into()));
                }
                chunks.push((seg[12], seg[14..].to_vec()));
            }
        }
        pos += 2 + len as u64;
    }
    if chunks.is_empty() {
        return Ok(None);
    }
    chunks.sort_by_key(|c| c.0);
    Ok(Some(chunks.into_iter().flat_map(|c| c.1).collect()))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// The profile's description ('desc' tag: v2 text or v4 multi-localised UTF-16).
pub(crate) fn description(icc: &[u8]) -> Option<String> {
    let count = be32(icc, 128)? as usize;
    for i in 0..count.min(256) {
        let at = 132 + i * 12;
        if icc.get(at..at + 4)? != b"desc" {
            continue;
        }
        let (off, len) = (be32(icc, at + 4)? as usize, be32(icc, at + 8)? as usize);
        let data = icc.get(off..off.checked_add(len)?)?;
        return match data.get(..4)? {
            b"desc" => {
                let n = be32(data, 8)? as usize;
                let text = data.get(12..12 + n.min(data.len().saturating_sub(12)))?;
                Some(String::from_utf8_lossy(text).trim_end_matches('\0').to_string())
            }
            b"mluc" => {
                // First record: its length and offset (from the tag's start).
                let (n, o) = (be32(data, 20)? as usize, be32(data, 24)? as usize);
                let units: Vec<u16> = data.get(o..o + n)?.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
            }
            _ => None,
        };
    }
    None
}

/// sRGB by its description: "sRGB IEC61966-2.1", "sRGB built-in", or libjxl's "RGB_D65_SRG_*_SRG".
pub(crate) fn is_srgb(icc: &[u8]) -> bool {
    description(icc).is_some_and(|d| {
        let lower = d.to_ascii_lowercase();
        lower.contains("srgb") || (d.starts_with("RGB_D65_SRG_") && d.ends_with("_SRG"))
    })
}

/// A complete RGB display profile ('acsp' signature) that is not sRGB.
fn usable(icc: &[u8]) -> bool {
    icc.len() >= 132 && icc.len() <= MAX_ICC && &icc[16..20] == b"RGB " && &icc[36..40] == b"acsp" && !is_srgb(icc)
}

/// `jpeg` with `icc` in APP2 segments after SOI (and after a JFIF APP0, which comes first).
pub(crate) fn embed_in_jpeg(jpeg: Vec<u8>, icc: &[u8]) -> Vec<u8> {
    if jpeg.len() < 4 || jpeg[..2] != [0xff, 0xd8] || icc.is_empty() {
        return jpeg;
    }
    let mut at = 2;
    if jpeg[2..4] == [0xff, 0xe0] && jpeg.len() >= 6 {
        at = (4 + u16::from_be_bytes([jpeg[4], jpeg[5]]) as usize).min(jpeg.len());
    }
    let chunks: Vec<&[u8]> = icc.chunks(APP2_CHUNK).collect();
    let mut out = Vec::with_capacity(jpeg.len() + icc.len() + chunks.len() * 18);
    out.extend_from_slice(&jpeg[..at]);
    for (i, c) in chunks.iter().enumerate() {
        out.extend_from_slice(&[0xff, 0xe2]);
        out.extend_from_slice(&((2 + 14 + c.len()) as u16).to_be_bytes());
        out.extend_from_slice(ICC_SIG);
        out.push(i as u8 + 1);
        out.push(chunks.len() as u8);
        out.extend_from_slice(c);
    }
    out.extend_from_slice(&jpeg[at..]);
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    /// A minimal RGB display profile with a v2 'desc' tag (padded to `pad` bytes of extra data).
    pub(crate) fn profile(desc: &str, pad: usize) -> Vec<u8> {
        let mut p = vec![0u8; 128];
        p[16..20].copy_from_slice(b"RGB ");
        p[20..24].copy_from_slice(b"XYZ ");
        p[36..40].copy_from_slice(b"acsp");
        p.extend_from_slice(&1u32.to_be_bytes());
        let tag_at = 132 + 12;
        let mut tag = b"desc\0\0\0\0".to_vec();
        tag.extend_from_slice(&((desc.len() + 1) as u32).to_be_bytes());
        tag.extend_from_slice(desc.as_bytes());
        tag.push(0);
        p.extend_from_slice(b"desc");
        p.extend_from_slice(&(tag_at as u32).to_be_bytes());
        p.extend_from_slice(&(tag.len() as u32).to_be_bytes());
        p.extend_from_slice(&tag);
        p.resize(p.len() + pad, 7);
        let n = p.len() as u32;
        p[..4].copy_from_slice(&n.to_be_bytes());
        p
    }

    /// The same with a v4 'mluc' description.
    fn profile_v4(desc: &str) -> Vec<u8> {
        let mut p = profile("x", 0);
        p.truncate(132 + 12);
        let text: Vec<u8> = desc.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
        let mut tag = b"mluc\0\0\0\0".to_vec();
        tag.extend_from_slice(&1u32.to_be_bytes());
        tag.extend_from_slice(&12u32.to_be_bytes());
        tag.extend_from_slice(b"enUS");
        tag.extend_from_slice(&(text.len() as u32).to_be_bytes());
        tag.extend_from_slice(&28u32.to_be_bytes());
        tag.extend_from_slice(&text);
        let len = tag.len() as u32;
        p[136..140].copy_from_slice(&144u32.to_be_bytes());
        p[140..144].copy_from_slice(&len.to_be_bytes());
        p.extend_from_slice(&tag);
        p
    }

    fn small_jpeg() -> Vec<u8> {
        crate::decode::encode_jpeg(&image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 30, 30, 255])), 90, [0, 0, 0])
    }

    #[test]
    fn descriptions_and_srgb() {
        assert_eq!(description(&profile("Display P3", 0)).as_deref(), Some("Display P3"));
        assert_eq!(description(&profile_v4("Adobe RGB (1998)")).as_deref(), Some("Adobe RGB (1998)"));
        assert!(is_srgb(&profile("sRGB IEC61966-2.1", 0)));
        assert!(is_srgb(&profile_v4("sRGB built-in")));
        assert!(is_srgb(&profile("RGB_D65_SRG_Per_SRG", 0)));
        assert!(!is_srgb(&profile("RGB_D65_DCI_Per_SRG", 0)));
        assert!(usable(&profile("Display P3", 0)));
        assert!(!usable(&profile("sRGB IEC61966-2.1", 0)));
        let mut grey = profile("Dot Gain 20%", 0);
        grey[16..20].copy_from_slice(b"GRAY");
        assert!(!usable(&grey));
        assert!(description(b"short").is_none());
    }

    #[test]
    fn jpeg_profiles_round_trip_in_one_or_many_segments() {
        for pad in [0, 150_000] {
            let icc = profile("Display P3", pad);
            let jpeg = embed_in_jpeg(small_jpeg(), &icc);
            assert_eq!(jpeg_profile(&mut Cursor::new(&jpeg), 0).unwrap().as_deref(), Some(icc.as_slice()));
            // Still a JPEG every decoder reads.
            assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 8);
        }
        assert_eq!(jpeg_profile(&mut Cursor::new(small_jpeg()), 0).unwrap(), None);
        assert!(jpeg_profile(&mut Cursor::new(b"not a jpeg".to_vec()), 0).is_err());
    }

    #[test]
    fn display_profile_reads_jpeg_and_png_and_skips_srgb() {
        let dir = tempfile::tempdir().unwrap();
        let p3 = profile("Display P3", 0);
        let jpg = dir.path().join("p3.jpg");
        std::fs::write(&jpg, embed_in_jpeg(small_jpeg(), &p3)).unwrap();
        assert_eq!(display_profile(&jpg, 0), Some(p3.clone()));
        let srgb = dir.path().join("srgb.jpg");
        std::fs::write(&srgb, embed_in_jpeg(small_jpeg(), &profile("sRGB IEC61966-2.1", 0))).unwrap();
        assert_eq!(display_profile(&srgb, 0), None);
        // A PNG with an iCCP chunk (written by the image crate's encoder).
        let png = dir.path().join("p3.png");
        let mut bytes = Vec::new();
        {
            use image::ImageEncoder;
            let mut enc = image::codecs::png::PngEncoder::new(&mut bytes);
            enc.set_icc_profile(p3.clone()).unwrap();
            enc.write_image(&[1, 2, 3, 255], 1, 1, image::ExtendedColorType::Rgba8).unwrap();
        }
        std::fs::write(&png, bytes).unwrap();
        assert_eq!(display_profile(&png, 0), Some(p3));
        assert_eq!(display_profile(&dir.path().join("gone.jpg"), 0), None);
    }

    #[test]
    fn raw_previews_keep_their_jpegs_profile() {
        let dir = tempfile::tempdir().unwrap();
        let adobe = profile("Adobe RGB (1998)", 0);
        let mut raw = crate::raw_preview::tests::tiff_raw(1);
        // The largest preview is the last bytes of the fixture: give it a profile.
        let big = crate::raw_preview::tests::jpeg(64, 48);
        let at = raw.len() - big.len();
        raw.truncate(at);
        let with = embed_in_jpeg(big.clone(), &adobe);
        raw.extend_from_slice(&with);
        // The strip length grows with the profile.
        let old = (big.len() as u32).to_le_bytes();
        let pos = raw[..200].windows(4).rposition(|w| w == old).unwrap();
        raw[pos..pos + 4].copy_from_slice(&(with.len() as u32).to_le_bytes());
        let p = dir.path().join("a.nef");
        std::fs::write(&p, raw).unwrap();
        assert_eq!(display_profile(&p, 0), Some(adobe));
    }
}
