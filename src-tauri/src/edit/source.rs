//! What a source file really is, read from its content: its format (a WebP saved as `.jpg` is a
//! WebP), whether it is animated, and whether a WebP is lossless. Decoding already goes by content
//! (`decode::sniff`); the editor's size, orientation, default format and lossless choices use
//! [`content_ext`] so they agree with it. Only the output's file name follows the extension.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::MediaError;

/// 16 KiB reads before giving up on finding a JXL header.
const JXL_HEADER_CHUNKS: usize = 64;
/// PNG chunks looked at for `acTL` before giving up (it must come before the first `IDAT`).
const PNG_CHUNKS: usize = 256;
/// RIFF chunks looked at in a WebP before giving up.
const WEBP_CHUNKS: usize = 64;

/// The lower-case extension of the file's name (empty when it has none).
pub fn name_ext(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// The format the file's first bytes say it is (one of our extensions), else its name's
/// extension. An unreadable file falls back to the name; the decode reports the error.
pub fn content_ext(path: &Path) -> String {
    let mut head = [0u8; 32];
    let sniffed = File::open(path).and_then(|mut f| f.read(&mut head)).ok().and_then(|n| crate::decode::sniff(&head[..n]));
    match sniffed {
        Some(ext) => ext.to_string(),
        None => name_ext(path),
    }
}

/// True when the image has more than one frame: an animated GIF, WebP (`ANIM` / VP8X animation
/// flag), APNG (`acTL` with 2+ frames before `IDAT`), AVIF sequence (`avis` brand) or JXL
/// animation. Decided by content, whatever the name says. The editor only reads the first frame,
/// so saving one would lose the animation.
pub fn is_animated(path: &Path) -> Result<bool, MediaError> {
    match content_ext(path).as_str() {
        "gif" => crate::scan::is_animated_gif(path),
        "webp" => webp_flags(path).map(|f| f.animated),
        "png" => apng(path),
        "avif" => avif_sequence(path),
        "jxl" => jxl_header(path).map(|h| h.animated),
        _ => Ok(false),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct WebpFlags {
    pub animated: bool,
    /// The image bitstream is VP8L (lossless).
    pub lossless: bool,
}

fn read_exact_at(f: &mut BufReader<File>, buf: &mut [u8]) -> std::io::Result<bool> {
    match f.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

/// Walks a WebP's RIFF chunks (headers only) up to its image bitstream.
pub fn webp_flags(path: &Path) -> Result<WebpFlags, MediaError> {
    let mut f = BufReader::new(File::open(path)?);
    let mut riff = [0u8; 12];
    if !read_exact_at(&mut f, &mut riff)? || &riff[..4] != b"RIFF" || &riff[8..12] != b"WEBP" {
        return Err(MediaError::Decode(format!("{} is not a WebP file", path.display())));
    }
    let mut flags = WebpFlags::default();
    for _ in 0..WEBP_CHUNKS {
        let mut head = [0u8; 8];
        if !read_exact_at(&mut f, &mut head)? {
            break;
        }
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
        let padded = size + (size & 1);
        match &head[..4] {
            b"VP8X" => {
                let mut b = [0u8; 1];
                if !read_exact_at(&mut f, &mut b)? {
                    break;
                }
                // Flags byte: Rsv Rsv ICC Alpha EXIF XMP Animation Rsv.
                flags.animated |= b[0] & 0x02 != 0;
                f.seek(SeekFrom::Current(padded as i64 - 1))?;
            }
            b"ANIM" | b"ANMF" => {
                flags.animated = true;
                return Ok(flags);
            }
            b"VP8L" => {
                flags.lossless = true;
                return Ok(flags);
            }
            b"VP8 " => return Ok(flags),
            _ => {
                f.seek(SeekFrom::Current(padded as i64))?;
            }
        }
    }
    Ok(flags)
}

/// True for an APNG with two or more frames: an `acTL` chunk before the first `IDAT`.
fn apng(path: &Path) -> Result<bool, MediaError> {
    let mut f = BufReader::new(File::open(path)?);
    let mut sig = [0u8; 8];
    if !read_exact_at(&mut f, &mut sig)? {
        return Ok(false);
    }
    for _ in 0..PNG_CHUNKS {
        let mut head = [0u8; 8];
        if !read_exact_at(&mut f, &mut head)? {
            return Ok(false);
        }
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as i64;
        match &head[4..8] {
            b"acTL" => {
                let mut frames = [0u8; 4];
                return Ok(read_exact_at(&mut f, &mut frames)? && u32::from_be_bytes(frames) > 1);
            }
            b"IDAT" | b"IEND" => return Ok(false),
            _ => {
                f.seek(SeekFrom::Current(len + 4))?; // data + CRC
            }
        }
    }
    Ok(false)
}

/// True when the AVIF's major brand is `avis` (an image sequence).
fn avif_sequence(path: &Path) -> Result<bool, MediaError> {
    let mut head = [0u8; 12];
    let n = File::open(path)?.read(&mut head)?;
    Ok(n >= 12 && &head[4..8] == b"ftyp" && head[8..12].eq_ignore_ascii_case(b"avis"))
}

pub struct JxlHeader {
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

/// Reads only as much of a JXL file as its image header needs.
pub fn jxl_header(path: &Path) -> Result<JxlHeader, MediaError> {
    use jxl_oxide::{InitializeResult, JxlImage};
    let err = |e: &dyn std::fmt::Display| MediaError::Decode(format!("jxl header of {}: {e}", path.display()));
    let mut file = File::open(path)?;
    let mut uninit = JxlImage::builder().build_uninit();
    let mut buf = vec![0u8; 16 * 1024];
    let mut valid = 0;
    for _ in 0..JXL_HEADER_CHUNKS {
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
            InitializeResult::Initialized(img) => {
                let animated = img.image_header().metadata.animation.is_some();
                return Ok(JxlHeader { width: img.width(), height: img.height(), animated });
            }
        }
    }
    Err(err(&"header not found"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::encode::{encode, EncodeMeta, OutputFormat};
    use std::path::PathBuf;

    fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut body = b"WEBP".to_vec();
        for (tag, data) in chunks {
            body.extend_from_slice(*tag);
            body.extend_from_slice(&(data.len() as u32).to_le_bytes());
            body.extend_from_slice(data);
            if data.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn png_with(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (tag, data) in chunks {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(*tag);
            out.extend_from_slice(data);
            out.extend_from_slice(&[0; 4]); // CRC (not checked here)
        }
        out
    }

    #[test]
    fn content_ext_goes_by_bytes_then_name() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        let webp = encode(&img, OutputFormat::Webp, 80, &EncodeMeta::default()).unwrap();
        assert_eq!(content_ext(&write(dir.path(), "photo.jpg", &webp)), "webp");
        assert_eq!(content_ext(&write(dir.path(), "notes.TXT", b"hello")), "txt");
        assert_eq!(content_ext(&dir.path().join("gone.PNG")), "png");
    }

    #[test]
    fn webp_flags_read_the_bitstream_kind_and_animation() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_fn(8, 8, |x, y| image::Rgba([(x * 30) as u8, (y * 30) as u8, 9, 255]));
        let lossy = encode(&img, OutputFormat::Webp, 80, &EncodeMeta::default()).unwrap();
        let lossless = encode(&img, OutputFormat::WebpLossless, 100, &EncodeMeta::default()).unwrap();
        assert_eq!(webp_flags(&write(dir.path(), "a.webp", &lossy)).unwrap(), WebpFlags { animated: false, lossless: false });
        assert_eq!(webp_flags(&write(dir.path(), "b.webp", &lossless)).unwrap(), WebpFlags { animated: false, lossless: true });
        // VP8X with ICC (odd size, padded) before the VP8L bitstream.
        let ext = riff(&[(b"VP8X", vec![0x20, 0, 0, 0, 7, 0, 0, 7, 0, 0]), (b"ICCP", vec![1, 2, 3]), (b"VP8L", vec![0x2f, 0, 0])]);
        assert_eq!(webp_flags(&write(dir.path(), "c.webp", &ext)).unwrap(), WebpFlags { animated: false, lossless: true });
        let anim = riff(&[(b"VP8X", vec![0x02, 0, 0, 0, 7, 0, 0, 7, 0, 0]), (b"ANIM", vec![0; 6])]);
        let p = write(dir.path(), "d.jpg", &anim); // wrong name: the content decides
        assert!(webp_flags(&p).unwrap().animated);
        assert!(is_animated(&p).unwrap());
        assert!(!is_animated(&write(dir.path(), "e.webp", &lossy)).unwrap());
    }

    #[test]
    fn apng_needs_two_frames_before_idat() {
        let dir = tempfile::tempdir().unwrap();
        let ihdr = (b"IHDR", vec![0; 13]);
        let actl = |n: u32| (b"acTL", [n.to_be_bytes(), 0u32.to_be_bytes()].concat());
        let two = png_with(&[ihdr.clone(), actl(2), (b"IDAT", vec![0; 3]), (b"IEND", vec![])]);
        let one = png_with(&[ihdr.clone(), actl(1), (b"IDAT", vec![0; 3])]);
        let late = png_with(&[ihdr.clone(), (b"IDAT", vec![0; 3]), actl(5)]);
        let still = png_with(&[ihdr, (b"IDAT", vec![0; 3]), (b"IEND", vec![])]);
        assert!(is_animated(&write(dir.path(), "a.png", &two)).unwrap());
        assert!(!is_animated(&write(dir.path(), "b.png", &one)).unwrap());
        assert!(!is_animated(&write(dir.path(), "c.png", &late)).unwrap());
        assert!(!is_animated(&write(dir.path(), "d.png", &still)).unwrap());
    }

    #[test]
    fn avif_sequence_brand() {
        let dir = tempfile::tempdir().unwrap();
        let seq = write(dir.path(), "a.avif", b"\0\0\0\x18ftypavis\0\0\0\0avifmif1");
        assert!(is_animated(&seq).unwrap());
        let still = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sample.avif");
        assert!(!is_animated(&still).unwrap());
    }

    #[test]
    fn jxl_header_reads_size_and_still() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_pixel(33, 21, image::Rgba([10, 20, 30, 255]));
        let p = write(dir.path(), "a.jxl", &encode(&img, OutputFormat::Jxl, 90, &EncodeMeta::default()).unwrap());
        let h = jxl_header(&p).unwrap();
        assert_eq!((h.width, h.height, h.animated), (33, 21, false));
        assert!(!is_animated(&p).unwrap());
    }
}
