//! Camera RAW files (CR2, CR3, NEF, NRW, ARW, DNG, ORF, RW2, RAF, PEF, SRW) shown through the JPEG
//! the camera embedded in them: near-instant, and full size on most Canon, Nikon, Sony and Fuji
//! bodies, so culling a folder of RAWs stays fast. No demosaicing happens here.
//!
//! Where the preview lives:
//! - TIFF-based files: IFD0, its chain, SubIFDs and the EXIF IFD, as JPEGInterchangeFormat/Length,
//!   as a JPEG-compressed (6/7) single strip, or (RW2) the JpgFromRaw tag 0x2E;
//! - RAF: the offset and length at bytes 84 and 88 of the header;
//! - CR3 (ISO-BMFF): the first track's first sample (the full-size JPEG), else the PRVW box.
//!
//! Of all candidates the largest baseline/progressive JPEG wins (lossless-JPEG raw data is skipped).
//! Only headers and the chosen JPEG are read, never the whole file. A RAW without one goes to the
//! camera codec Windows has (WIC, the Raw Image Extension). No Tauri dependency.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use image::RgbaImage;

use crate::error::MediaError;

/// A camera RAW extension (lowercase); the list is `scan::is_raw`'s.
pub(crate) fn is_raw(ext: &str) -> bool {
    crate::scan::is_raw(ext)
}

/// Largest embedded JPEG accepted (real ones are up to a few tens of MB).
const MAX_JPEG: u64 = 256 * 1024 * 1024;
const MAX_IFDS: usize = 64;
const MAX_ENTRIES: u16 = 2000;
/// Canon's metadata box in CR3 `moov` (holds CMT1, a TIFF IFD0).
const CANON_UUID: [u8; 16] = [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];
/// CR3 preview box (holds PRVW).
const PREVIEW_UUID: [u8; 16] = [0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16];

/// The chosen preview: where it is, its size and the RAW's orientation (if it says).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Found {
    pub offset: u64,
    pub len: u64,
    pub width: u32,
    pub height: u32,
    pub orientation: Option<u32>,
}

trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

fn read_at(r: &mut dyn Source, at: u64, buf: &mut [u8]) -> Option<()> {
    r.seek(SeekFrom::Start(at)).ok()?;
    r.read_exact(buf).ok()
}

#[derive(Clone, Copy)]
struct Order(bool); // true = little-endian

impl Order {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.0 { u16::from_le_bytes(a) } else { u16::from_be_bytes(a) }
    }
    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self.0 { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }
    }
}

/// (width, height) of a baseline or progressive JPEG at `at`; `None` for anything else (lossless
/// JPEG raw data, not a JPEG, or truncated).
fn jpeg_size(r: &mut dyn Source, at: u64, len: u64) -> Option<(u32, u32)> {
    let mut soi = [0u8; 2];
    read_at(r, at, &mut soi)?;
    if soi != [0xff, 0xd8] {
        return None;
    }
    let end = at + len;
    let mut pos = at + 2;
    for _ in 0..256 {
        let mut m = [0u8; 4];
        read_at(r, pos, &mut m)?;
        if m[0] != 0xff {
            return None;
        }
        let marker = m[1];
        if marker == 0xff {
            pos += 1;
            continue;
        }
        let seg = u16::from_be_bytes([m[2], m[3]]) as u64;
        match marker {
            0xc0..=0xc2 => {
                let mut sof = [0u8; 5];
                read_at(r, pos + 4, &mut sof)?;
                let h = u16::from_be_bytes([sof[1], sof[2]]) as u32;
                let w = u16::from_be_bytes([sof[3], sof[4]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            // Lossless, hierarchical and arithmetic frames: not something to show.
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf | 0xda | 0xd9 => return None,
            0x01 | 0xd0..=0xd7 => pos += 2,
            _ => pos += 2 + seg,
        }
        if pos >= end {
            return None;
        }
    }
    None
}

#[derive(Default)]
struct Scan {
    candidates: Vec<(u64, u64)>,
    orientation: Option<u32>,
}

/// Walks the TIFF structure starting at `base` (its header).
fn walk_tiff(r: &mut dyn Source, base: u64, scan: &mut Scan) -> Option<()> {
    let mut head = [0u8; 8];
    read_at(r, base, &mut head)?;
    let order = match &head[..2] {
        b"II" => Order(true),
        b"MM" => Order(false),
        _ => return None,
    };
    let mut queue = vec![(order.u32(&head[4..8]) as u64, true)];
    let mut seen = HashSet::new();
    while let Some((ifd, first)) = queue.pop() {
        if ifd == 0 || !seen.insert(ifd) || seen.len() > MAX_IFDS {
            continue;
        }
        let mut n = [0u8; 2];
        if read_at(r, base + ifd, &mut n).is_none() {
            continue;
        }
        let count = order.u16(&n).min(MAX_ENTRIES);
        let mut entries = vec![0u8; count as usize * 12 + 4];
        if read_at(r, base + ifd + 2, &mut entries).is_none() {
            continue;
        }
        let (mut jif, mut jif_len, mut compression, mut strip, mut strip_len) = (None, None, None, None, None);
        for e in entries[..count as usize * 12].chunks_exact(12) {
            let tag = order.u16(&e[0..2]);
            let kind = order.u16(&e[2..4]);
            let n = order.u32(&e[4..8]) as u64;
            let short = || order.u16(&e[8..10]) as u64;
            let long = || order.u32(&e[8..12]) as u64;
            // SHORT and LONG values that fit inline (one of them).
            let value = || if kind == 3 { short() } else { long() };
            match tag {
                0x0112 if first && n == 1 => scan.orientation = Some(value() as u32).filter(|o| (1..=8).contains(o)),
                0x0103 if n == 1 => compression = Some(value()),
                0x0111 if n == 1 => strip = Some(value()),
                0x0117 if n == 1 => strip_len = Some(value()),
                0x0201 => jif = Some(value()),
                0x0202 => jif_len = Some(value()),
                // RW2 JpgFromRaw: the JPEG bytes as an UNDEFINED value.
                0x002e if n > 4 => scan.candidates.push((base + long(), n)),
                // SubIFDs (one inline offset, or an array of offsets) and the EXIF IFD.
                0x014a if n == 1 => queue.push((long(), false)),
                0x014a if n > 1 && n <= 16 => {
                    let mut offs = vec![0u8; n as usize * 4];
                    if read_at(r, base + long(), &mut offs).is_some() {
                        queue.extend(offs.chunks_exact(4).map(|o| (order.u32(o) as u64, false)));
                    }
                }
                0x8769 => queue.push((long(), false)),
                _ => {}
            }
        }
        if let (Some(o), Some(l)) = (jif, jif_len) {
            scan.candidates.push((base + o, l));
        }
        if let (Some(6 | 7), Some(o), Some(l)) = (compression, strip, strip_len) {
            scan.candidates.push((base + o, l));
        }
        let next = order.u32(&entries[count as usize * 12..]) as u64;
        queue.push((next, false));
    }
    Some(())
}

/// ISO-BMFF boxes in `[from, to)`: (type, payload start, payload end).
fn boxes(r: &mut dyn Source, from: u64, to: u64) -> Vec<([u8; 4], u64, u64)> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos + 8 <= to && out.len() < 512 {
        let mut h = [0u8; 8];
        if read_at(r, pos, &mut h).is_none() {
            break;
        }
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let kind = [h[4], h[5], h[6], h[7]];
        let mut header = 8;
        if size == 1 {
            let mut big = [0u8; 8];
            if read_at(r, pos + 8, &mut big).is_none() {
                break;
            }
            size = u64::from_be_bytes(big);
            header = 16;
        } else if size == 0 {
            size = to - pos;
        }
        if size < header || pos + size > to {
            break;
        }
        out.push((kind, pos + header, pos + size));
        pos += size;
    }
    out
}

fn find_box(r: &mut dyn Source, from: u64, to: u64, kind: &[u8; 4]) -> Option<(u64, u64)> {
    boxes(r, from, to).into_iter().find(|b| &b.0 == kind).map(|b| (b.1, b.2))
}

/// CR3: the first track's first sample (full-size JPEG), the PRVW preview, and CMT1's orientation.
fn walk_cr3(r: &mut dyn Source, len: u64, scan: &mut Scan) -> Option<()> {
    let top = boxes(r, 0, len);
    for (kind, start, end) in &top {
        if kind == b"uuid" && end - start > 16 {
            let mut id = [0u8; 16];
            read_at(r, *start, &mut id)?;
            if id == PREVIEW_UUID {
                // uuid, 8 bytes, then a PRVW box: 4 unknown, 2 unknown, w, h, 2 unknown, size, JPEG.
                if let Some((p, pend)) = find_box(r, start + 24, *end, b"PRVW") {
                    let mut h = [0u8; 14];
                    if read_at(r, p, &mut h).is_some() {
                        let size = u32::from_be_bytes([h[10], h[11], h[12], h[13]]) as u64;
                        if p + 14 + size <= pend {
                            scan.candidates.push((p + 14, size));
                        }
                    }
                }
            }
        }
    }
    let (moov, moov_end) = top.iter().find(|b| &b.0 == b"moov").map(|b| (b.1, b.2))?;
    let inner = boxes(r, moov, moov_end);
    for (kind, start, end) in &inner {
        if kind == b"uuid" && end - start > 16 {
            let mut id = [0u8; 16];
            read_at(r, *start, &mut id)?;
            if id == CANON_UUID {
                if let Some((cmt1, _)) = find_box(r, start + 16, *end, b"CMT1") {
                    let mut ifd0 = Scan::default();
                    walk_tiff(r, cmt1, &mut ifd0);
                    scan.orientation = ifd0.orientation;
                }
            }
        }
    }
    let (trak, trak_end) = inner.iter().find(|b| &b.0 == b"trak").map(|b| (b.1, b.2))?;
    let (mdia, mdia_end) = find_box(r, trak, trak_end, b"mdia")?;
    let (minf, minf_end) = find_box(r, mdia, mdia_end, b"minf")?;
    let (stbl, stbl_end) = find_box(r, minf, minf_end, b"stbl")?;
    let (stsz, _) = find_box(r, stbl, stbl_end, b"stsz")?;
    let mut sz = [0u8; 16];
    read_at(r, stsz, &mut sz)?;
    let uniform = u32::from_be_bytes([sz[4], sz[5], sz[6], sz[7]]) as u64;
    let size = if uniform != 0 { uniform } else { u32::from_be_bytes([sz[12], sz[13], sz[14], sz[15]]) as u64 };
    let offset = if let Some((co64, _)) = find_box(r, stbl, stbl_end, b"co64") {
        let mut c = [0u8; 16];
        read_at(r, co64, &mut c)?;
        u64::from_be_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]])
    } else {
        let (stco, _) = find_box(r, stbl, stbl_end, b"stco")?;
        let mut c = [0u8; 12];
        read_at(r, stco, &mut c)?;
        u32::from_be_bytes([c[8], c[9], c[10], c[11]]) as u64
    };
    scan.candidates.push((offset, size));
    Some(())
}

fn find_in(r: &mut dyn Source, len: u64) -> Result<Found, MediaError> {
    let mut head = [0u8; 16];
    let n = {
        r.seek(SeekFrom::Start(0))?;
        r.read(&mut head)?
    };
    let head = &head[..n];
    let mut scan = Scan::default();
    if head.starts_with(b"FUJIFILMCCD-RAW") {
        let mut at = [0u8; 8];
        read_at(r, 84, &mut at).ok_or_else(|| MediaError::Decode("raf: short header".into()))?;
        let offset = u32::from_be_bytes([at[0], at[1], at[2], at[3]]) as u64;
        let size = u32::from_be_bytes([at[4], at[5], at[6], at[7]]) as u64;
        scan.candidates.push((offset, size));
    } else if head.len() >= 12 && &head[4..8] == b"ftyp" && &head[8..12] == b"crx " {
        walk_cr3(r, len, &mut scan);
    } else if head.starts_with(b"II") || head.starts_with(b"MM") {
        walk_tiff(r, 0, &mut scan);
    } else {
        return Err(MediaError::Decode("raw: not a format with an embedded preview Lumen knows".into()));
    }
    let mut best: Option<Found> = None;
    for (offset, l) in scan.candidates {
        if !(64..=MAX_JPEG).contains(&l) || offset.saturating_add(l) > len {
            continue;
        }
        let Some((w, h)) = jpeg_size(r, offset, l) else { continue };
        if best.is_none_or(|b| w as u64 * h as u64 > b.width as u64 * b.height as u64) {
            best = Some(Found { offset, len: l, width: w, height: h, orientation: scan.orientation });
        }
    }
    best.ok_or_else(|| MediaError::Decode("raw: no embedded preview".into()))
}

/// Where the preview of the RAW at `path` is, and its size.
pub(crate) fn find(path: &Path) -> Result<Found, MediaError> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    find_in(&mut f, len)
}

fn read_jpeg(path: &Path, found: &Found) -> Result<Vec<u8>, MediaError> {
    let mut f = File::open(path)?;
    let mut bytes = vec![0u8; found.len as usize];
    f.seek(SeekFrom::Start(found.offset))?;
    f.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// A RAW without a usable embedded JPEG (some DNGs from phones and scanners) is decoded by the
/// camera codec Windows has (the Raw Image Extension), which applies the orientation itself.
/// Without one it is `Unsupported`.
fn no_preview(e: &MediaError) -> bool {
    matches!(e, MediaError::Decode(_))
}

/// The embedded preview decoded (DCT-scaled towards `target`), with the orientation to apply:
/// the RAW's own when it says, else the JPEG's.
pub(crate) fn decode(path: &Path, target: u32) -> Result<(RgbaImage, u32), MediaError> {
    let found = match find(path) {
        Ok(f) => f,
        Err(e) if no_preview(&e) => {
            eprintln!("lumen: {} has no embedded preview ({e}); trying the Windows camera codec", path.display());
            return crate::wic::decode_scaled(path, target).map(|i| (i, 1));
        }
        Err(e) => return Err(e),
    };
    let bytes = read_jpeg(path, &found)?;
    let (img, jpeg_orientation) = crate::decode::decode_jpeg_bytes(&bytes, target)?;
    Ok((img, found.orientation.unwrap_or(jpeg_orientation)))
}

/// Stored size of the preview and the orientation it is shown with.
pub(crate) fn header(path: &Path) -> Result<(u32, u32, u32), MediaError> {
    let found = match find(path) {
        Ok(f) => f,
        Err(e) if no_preview(&e) => return crate::wic::dimensions(path).map(|(w, h)| (w, h, 1)),
        Err(e) => return Err(e),
    };
    let orientation = match found.orientation {
        Some(o) => o,
        None => {
            // Only the start of the JPEG is needed for its EXIF orientation.
            let head = Found { len: found.len.min(256 * 1024), ..found };
            crate::decode::exif_orientation(&read_jpeg(path, &head)?)
        }
    };
    Ok((found.width, found.height, orientation))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    pub(crate) fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 7) as u8, (y * 5) as u8, 90]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .encode(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    /// A little-endian TIFF-based "RAW": IFD0 (orientation, a small JPEGInterchangeFormat preview)
    /// pointing to a SubIFD with a larger JPEG-compressed strip.
    pub(crate) fn tiff_raw(orientation: u16) -> Vec<u8> {
        let small = jpeg(16, 12);
        let big = jpeg(64, 48);
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        // IFD0 at 8: 4 entries.
        let ifd0_len = 2 + 4 * 12 + 4;
        let sub_at = 8 + ifd0_len;
        let sub_len = 2 + 3 * 12 + 4;
        let small_at = (sub_at + sub_len) as u32;
        let big_at = small_at + small.len() as u32;
        let entry = |out: &mut Vec<u8>, tag: u16, kind: u16, n: u32, v: u32| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        };
        out.extend_from_slice(&4u16.to_le_bytes());
        entry(&mut out, 0x0112, 3, 1, orientation as u32);
        entry(&mut out, 0x014a, 4, 1, sub_at as u32);
        entry(&mut out, 0x0201, 4, 1, small_at);
        entry(&mut out, 0x0202, 4, 1, small.len() as u32);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        entry(&mut out, 0x0103, 3, 1, 7);
        entry(&mut out, 0x0111, 4, 1, big_at);
        entry(&mut out, 0x0117, 4, 1, big.len() as u32);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&small);
        out.extend_from_slice(&big);
        out
    }

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut b = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(payload);
        b
    }

    /// A CR3-shaped file: ftyp crx, moov with Canon's uuid (CMT1 orientation) and one track whose
    /// first sample is the JPEG, then mdat.
    pub(crate) fn cr3(orientation: u16) -> Vec<u8> {
        let full = jpeg(80, 60);
        let mut cmt1 = b"II*\0\x08\0\0\0".to_vec();
        cmt1.extend_from_slice(&1u16.to_le_bytes());
        cmt1.extend_from_slice(&0x0112u16.to_le_bytes());
        cmt1.extend_from_slice(&3u16.to_le_bytes());
        cmt1.extend_from_slice(&1u32.to_le_bytes());
        cmt1.extend_from_slice(&(orientation as u32).to_le_bytes());
        cmt1.extend_from_slice(&0u32.to_le_bytes());
        let mut canon = CANON_UUID.to_vec();
        canon.extend(bx(b"CMT1", &cmt1));
        let build = |offset: u64| {
            let mut stsz = vec![0u8; 4];
            stsz.extend_from_slice(&0u32.to_be_bytes());
            stsz.extend_from_slice(&1u32.to_be_bytes());
            stsz.extend_from_slice(&(full.len() as u32).to_be_bytes());
            let mut co64 = vec![0u8; 4];
            co64.extend_from_slice(&1u32.to_be_bytes());
            co64.extend_from_slice(&offset.to_be_bytes());
            let stbl = [bx(b"stsz", &stsz), bx(b"co64", &co64)].concat();
            let trak = bx(b"trak", &bx(b"mdia", &bx(b"minf", &bx(b"stbl", &stbl))));
            let moov = bx(b"moov", &[bx(b"uuid", &canon), trak].concat());
            let ftyp = bx(b"ftyp", b"crx \0\0\0\x01crx isom");
            [ftyp, moov].concat()
        };
        let head_len = build(0).len() as u64;
        let mut out = build(head_len + 8);
        out.extend(bx(b"mdat", &full));
        out
    }

    #[test]
    fn tiff_raws_use_the_largest_preview_and_ifd0_orientation() {
        let raw = tiff_raw(6);
        let len = raw.len() as u64;
        let f = find_in(&mut Cursor::new(raw), len).unwrap();
        assert_eq!((f.width, f.height, f.orientation), (64, 48, Some(6)));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("IMG_0001.CR2");
        std::fs::write(&p, tiff_raw(6)).unwrap();
        let (img, o) = decode(&p, u32::MAX).unwrap();
        assert_eq!((img.dimensions(), o), ((64, 48), 6));
        assert_eq!(header(&p).unwrap(), (64, 48, 6));
    }

    #[test]
    fn lossless_jpeg_raw_data_is_skipped() {
        let mut raw = tiff_raw(1);
        // Turn the big strip's SOF0 into SOF3 (lossless): it is raw data, not a picture.
        let big = jpeg(64, 48);
        let at = raw.len() - big.len();
        let sof = raw[at..].windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        raw[at + sof + 1] = 0xc3;
        let len = raw.len() as u64;
        let f = find_in(&mut Cursor::new(raw), len).unwrap();
        assert_eq!((f.width, f.height), (16, 12));
    }

    #[test]
    fn raf_header_points_at_the_jpeg() {
        let jpg = jpeg(40, 30);
        let mut raf = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
        raf.resize(100, 0);
        raf[84..88].copy_from_slice(&100u32.to_be_bytes());
        raf[88..92].copy_from_slice(&(jpg.len() as u32).to_be_bytes());
        raf.extend_from_slice(&jpg);
        let len = raf.len() as u64;
        let f = find_in(&mut Cursor::new(raf), len).unwrap();
        assert_eq!((f.offset, f.width, f.height, f.orientation), (100, 40, 30, None));
    }

    #[test]
    fn cr3_first_track_and_cmt1_orientation() {
        let file = cr3(8);
        let len = file.len() as u64;
        let f = find_in(&mut Cursor::new(file), len).unwrap();
        assert_eq!((f.width, f.height, f.orientation), (80, 60, Some(8)));
    }

    #[test]
    fn rw2_jpg_from_raw_tag() {
        let jpg = jpeg(24, 16);
        let mut rw2 = b"IIU\0\x08\0\0\0".to_vec();
        rw2.extend_from_slice(&1u16.to_le_bytes());
        rw2.extend_from_slice(&0x002eu16.to_le_bytes());
        rw2.extend_from_slice(&7u16.to_le_bytes());
        rw2.extend_from_slice(&(jpg.len() as u32).to_le_bytes());
        rw2.extend_from_slice(&26u32.to_le_bytes());
        rw2.extend_from_slice(&0u32.to_le_bytes());
        rw2.extend_from_slice(&jpg);
        let len = rw2.len() as u64;
        let f = find_in(&mut Cursor::new(rw2), len).unwrap();
        assert_eq!((f.offset, f.width), (26, 24));
    }

    #[test]
    fn without_a_preview_the_windows_codec_is_asked() {
        // Not a RAW any codec reads: the error says so, nothing panics or loops.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("scan.dng");
        std::fs::write(&p, b"II*\0\x08\0\0\0\0\0\0\0\0\0").unwrap();
        assert!(decode(&p, 512).is_err());
        assert!(header(&p).is_err());
        assert!(matches!(decode(&dir.path().join("gone.dng"), 512), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn hostile_files_fail_cleanly() {
        let len = |b: &Vec<u8>| b.len() as u64;
        // An IFD that points at itself, offsets past the end, garbage.
        let mut looped = b"II*\0\x08\0\0\0\x01\0".to_vec();
        looped.extend_from_slice(&[0x01, 0x02, 4, 0, 1, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f, 8, 0, 0, 0]);
        for bytes in [looped, b"II*\0\xff\xff\xff\xff".to_vec(), b"nothing here".to_vec(), Vec::new()] {
            let n = len(&bytes);
            assert!(matches!(find_in(&mut Cursor::new(bytes), n), Err(MediaError::Decode(_))));
        }
    }
}
