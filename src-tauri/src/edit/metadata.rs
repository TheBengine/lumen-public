//! Copies EXIF, XMP and the ICC profile from a source file into an edited output.
//!
//! Orientation is reset to 1 in EXIF and XMP (the pixels are already upright), the pixel
//! dimensions are updated and the embedded EXIF thumbnail is dropped. When the EXIF cannot be
//! patched it is dropped, and the XMP with it. Formats that cannot carry a block
//! get what they can: JXL takes EXIF/ICC at encode time, BMP takes nothing. XMP is copied
//! JPEG to JPEG only.

use std::collections::HashSet;
use std::io::BufReader;
use std::path::Path;

use img_parts::jpeg::{markers, Jpeg, JpegSegment};
use img_parts::{Bytes, DynImage, ImageEXIF, ImageICC};
use serde::{Deserialize, Serialize};

use super::encode::OutputFormat;
use crate::error::MediaError;

const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
/// A JPEG segment holds at most 65533 content bytes.
const JPEG_SEGMENT_MAX: usize = 65_533;

const TAG_ORIENTATION: u16 = 0x0112;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_GPS_IFD: u16 = 0x8825;
const TAG_INTEROP_IFD: u16 = 0xA005;
const TAG_MAKER_NOTE: u16 = 0x927C;
const TAG_PIXEL_X: u16 = 0xA002;
const TAG_PIXEL_Y: u16 = 0xA003;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;

/// What a save copies from the source's metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetadataMode {
    /// Everything (Orientation, size and thumbnail fixed as always).
    #[default]
    Keep,
    /// Everything but where the photo was taken: the GPS block and the maker notes (which can hold
    /// location too) are blanked, and an XMP packet that mentions GPS is left out.
    NoLocation,
    /// Only the colour profile (it changes how the picture looks); no EXIF, XMP or IPTC.
    None,
}

/// Metadata blocks read from a source file. `exif` is raw TIFF bytes (`II*\0` / `MM\0*`),
/// `xmp` is the XMP packet without the JPEG APP1 header, `icc` is the raw profile.
#[derive(Debug, Clone, Default)]
pub struct SourceMeta {
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
}

/// True when the ICC header's data colour space is RGB. Decoders here output RGB pixels, so a
/// CMYK or grayscale profile would be wrong (and libjxl rejects it).
pub fn rgb_icc(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"RGB ")
}

/// Reads EXIF, XMP and ICC from `path`. Failures are logged and leave the field `None`.
pub fn read_meta(path: &Path) -> SourceMeta {
    let mut meta = SourceMeta::default();

    match std::fs::File::open(path) {
        Ok(file) => match exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
            Ok(exif) => meta.exif = Some(exif.buf().to_vec()),
            Err(exif::Error::NotFound(_)) => {}
            Err(e) => eprintln!("lumen: read EXIF from {}: {e}", path.display()),
        },
        Err(e) => eprintln!("lumen: open {} for EXIF: {e}", path.display()),
    }

    if icc_via_wic(path) {
        // img-parts cannot parse HEIF containers; WIC hands out the frame's color context.
        match crate::wic::icc_profile(path) {
            Ok(icc) => meta.icc = icc,
            Err(e) => eprintln!("lumen: read ICC from {}: {e}", path.display()),
        }
        return meta;
    }

    match std::fs::read(path) {
        Ok(data) => match DynImage::from_bytes(Bytes::from(data)) {
            Ok(Some(image)) => {
                meta.icc = image.icc_profile().map(|b| b.to_vec());
                if let DynImage::Jpeg(jpeg) = &image {
                    meta.xmp = jpeg_xmp(jpeg);
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("lumen: read ICC/XMP from {}: {e}", path.display()),
        },
        Err(e) => eprintln!("lumen: read {} for ICC/XMP: {e}", path.display()),
    }
    meta
}

/// HEIC/HEIF/AVIF: the ICC profile comes from WIC (XMP is copied JPEG to JPEG only).
fn icc_via_wic(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "heic" | "heif" | "avif")
}

fn jpeg_xmp(jpeg: &Jpeg) -> Option<Vec<u8>> {
    jpeg.segments_by_marker(markers::APP1)
        .find_map(|s| s.contents().strip_prefix(XMP_HEADER).map(<[u8]>::to_vec))
}

const XMP_ORIENTATION: &[u8] = b"tiff:Orientation";

/// `xmp` with every `tiff:Orientation` set to 1 (the pixels are upright), in attribute form
/// (`tiff:Orientation="6"`) and element form (`<tiff:Orientation>6</tiff:Orientation>`).
/// Everything else is copied byte for byte.
pub fn reset_xmp_orientation(xmp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(xmp.len());
    let mut i = 0;
    while let Some(k) = find(&xmp[i..], XMP_ORIENTATION) {
        let start = i + k;
        let after = start + XMP_ORIENTATION.len();
        out.extend_from_slice(&xmp[i..after]);
        i = after;
        let Some(value) = orientation_value(xmp, start, after) else { continue };
        out.extend_from_slice(&xmp[after..value.start]);
        out.push(b'1');
        i = value.end;
    }
    out.extend_from_slice(&xmp[i..]);
    out
}

/// The byte range of the orientation value that belongs to the name at `start..after`.
fn orientation_value(xmp: &[u8], start: usize, after: usize) -> Option<std::ops::Range<usize>> {
    let skip_ws = |mut j: usize| {
        while xmp.get(j).is_some_and(u8::is_ascii_whitespace) {
            j += 1;
        }
        j
    };
    if xmp.get(after).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        return None; // a longer name starting with "tiff:Orientation"
    }
    let prev = start.checked_sub(1).and_then(|p| xmp.get(p)).copied();
    let range = match prev {
        // Closing tag, or a longer name ending in "tiff:Orientation".
        Some(b'/') => return None,
        Some(c) if c.is_ascii_alphanumeric() || c == b'_' || c == b':' => return None,
        // Element form: `<tiff:Orientation ...>value</tiff:Orientation>`.
        Some(b'<') => {
            let gt = after + find(&xmp[after..], b">")?;
            if xmp[gt - 1] == b'/' {
                return None;
            }
            let lt = gt + 1 + find(&xmp[gt + 1..], b"<")?;
            let (s, e) = trim(xmp, gt + 1, lt);
            s..e
        }
        // Attribute form: `tiff:Orientation = "value"`.
        _ => {
            let eq = skip_ws(after);
            if xmp.get(eq) != Some(&b'=') {
                return None;
            }
            let q = skip_ws(eq + 1);
            let quote = *xmp.get(q).filter(|c| **c == b'"' || **c == b'\'')?;
            let end = q + 1 + xmp[q + 1..].iter().position(|&c| c == quote)?;
            let (s, e) = trim(xmp, q + 1, end);
            s..e
        }
    };
    (!range.is_empty() && xmp[range.clone()].iter().all(u8::is_ascii_digit)).then_some(range)
}

fn trim(b: &[u8], mut s: usize, mut e: usize) -> (usize, usize) {
    while s < e && b[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && b[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Rewrites (or, when `keep` is false, removes) the XMP APP1 segments of `jpeg` so they agree
/// with the upright pixels; see [`reset_xmp_orientation`]. The lossless path copies every marker.
pub fn fix_jpeg_xmp(jpeg: &mut Jpeg, keep: bool) {
    let segments = jpeg.segments_mut();
    let is_xmp = |s: &JpegSegment| s.marker() == markers::APP1 && s.contents().starts_with(XMP_HEADER);
    if !keep {
        segments.retain(|s| !is_xmp(s));
        return;
    }
    for s in segments.iter_mut().filter(|s| is_xmp(s)) {
        let mut contents = XMP_HEADER.to_vec();
        contents.extend_from_slice(&reset_xmp_orientation(&s.contents()[XMP_HEADER.len()..]));
        if contents.len() <= JPEG_SEGMENT_MAX {
            *s = JpegSegment::new_with_contents(markers::APP1, Bytes::from(contents));
        }
    }
}

fn u16_at(b: &[u8], off: usize, le: bool) -> Option<u16> {
    let a: [u8; 2] = b.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(if le { u16::from_le_bytes(a) } else { u16::from_be_bytes(a) })
}

fn u32_at(b: &[u8], off: usize, le: bool) -> Option<u32> {
    let a: [u8; 4] = b.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
}

fn put_u16(b: &mut [u8], off: usize, v: u16, le: bool) -> Option<()> {
    let s = b.get_mut(off..off.checked_add(2)?)?;
    s.copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
    Some(())
}

fn put_u32(b: &mut [u8], off: usize, v: u32, le: bool) -> Option<()> {
    let s = b.get_mut(off..off.checked_add(4)?)?;
    s.copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
    Some(())
}

/// Entry offsets of the IFD at `off`, plus the offset of its next-IFD field.
fn ifd_entries(b: &[u8], off: usize, le: bool) -> Option<(Vec<usize>, usize)> {
    let count = u16_at(b, off, le)? as usize;
    let end = off.checked_add(2)?.checked_add(count.checked_mul(12)?)?;
    if end.checked_add(4)? > b.len() {
        return None;
    }
    Some(((0..count).map(|i| off + 2 + i * 12).collect(), end))
}

fn type_size(t: u16) -> usize {
    match t {
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

/// One past the last byte used by the IFD at `off`, its out-of-line values and its sub-IFDs.
/// Each IFD offset is walked at most once, so self-referencing pointers cannot loop or multiply.
fn ifd_extent(b: &[u8], off: usize, le: bool, seen: &mut HashSet<usize>) -> Option<usize> {
    if !seen.insert(off) {
        return Some(0);
    }
    let (entries, next_field) = ifd_entries(b, off, le)?;
    let mut end = next_field + 4;
    for e in entries {
        let tag = u16_at(b, e, le)?;
        let size = type_size(u16_at(b, e + 2, le)?).checked_mul(u32_at(b, e + 4, le)? as usize)?;
        if size > 4 {
            let start = u32_at(b, e + 8, le)? as usize;
            end = end.max(start.checked_add(size)?);
        }
        if matches!(tag, TAG_EXIF_IFD | TAG_GPS_IFD | TAG_INTEROP_IFD) {
            let sub = u32_at(b, e + 8, le)? as usize;
            end = end.max(ifd_extent(b, sub, le, seen)?);
        }
    }
    Some(end)
}

/// Value of a SHORT or LONG entry holding one value.
fn entry_uint(b: &[u8], e: usize, le: bool) -> Option<u32> {
    match (u16_at(b, e + 2, le)?, u32_at(b, e + 4, le)?) {
        (TYPE_SHORT, 1) => u16_at(b, e + 8, le).map(u32::from),
        (TYPE_LONG, 1) => u32_at(b, e + 8, le),
        _ => None,
    }
}

/// Zeroes the IFD1 table, its out-of-line values and the thumbnail it points at.
fn zero_thumbnail(b: &mut [u8], ifd1: usize, le: bool) {
    let Some((entries, next_field)) = ifd_entries(b, ifd1, le) else { return };
    let mut ranges = vec![(ifd1, next_field + 4)];
    let (mut offset, mut length) = (None, None);
    for e in entries {
        let (Some(tag), Some(ty), Some(count)) = (u16_at(b, e, le), u16_at(b, e + 2, le), u32_at(b, e + 4, le)) else {
            continue;
        };
        let size = type_size(ty).saturating_mul(count as usize);
        if size > 4 {
            if let Some(start) = u32_at(b, e + 8, le) {
                ranges.push((start as usize, (start as usize).saturating_add(size)));
            }
        }
        match tag {
            0x0201 => offset = entry_uint(b, e, le),
            0x0202 => length = entry_uint(b, e, le),
            _ => {}
        }
    }
    if let (Some(o), Some(l)) = (offset, length) {
        ranges.push((o as usize, (o as usize).saturating_add(l as usize)));
    }
    for (start, end) in ranges {
        let end = end.min(b.len());
        if start < end {
            b[start..end].fill(0);
        }
    }
}

/// Returns `tiff` with Orientation set to 1, PixelX/YDimension set to `width`/`height` (when
/// present) and IFD1 (the thumbnail) cut. `None` if the TIFF is malformed.
pub fn patch_exif(tiff: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let le = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let mut b = tiff.to_vec();
    let ifd0 = u32_at(&b, 4, le)? as usize;
    let (entries, next_field) = ifd_entries(&b, ifd0, le)?;

    let mut exif_ifd = None;
    for &e in &entries {
        match u16_at(&b, e, le)? {
            TAG_ORIENTATION => {
                // Anything but a single SHORT cannot be reset safely; the caller drops the EXIF.
                if u16_at(&b, e + 2, le)? != TYPE_SHORT || u32_at(&b, e + 4, le)? != 1 {
                    return None;
                }
                put_u16(&mut b, e + 8, 1, le)?;
            }
            TAG_EXIF_IFD => exif_ifd = Some(u32_at(&b, e + 8, le)? as usize),
            _ => {}
        }
    }
    if let Some(off) = exif_ifd {
        let (sub, _) = ifd_entries(&b, off, le)?;
        for e in sub {
            let value = match u16_at(&b, e, le)? {
                TAG_PIXEL_X => width,
                TAG_PIXEL_Y => height,
                _ => continue,
            };
            if u32_at(&b, e + 4, le)? != 1 {
                continue;
            }
            match u16_at(&b, e + 2, le)? {
                TYPE_SHORT if value <= u16::MAX as u32 => {
                    put_u16(&mut b, e + 8, value as u16, le)?;
                }
                // Too large for a SHORT: widen the entry in place (the value field holds 4 bytes).
                TYPE_SHORT | TYPE_LONG => {
                    put_u16(&mut b, e + 2, TYPE_LONG, le)?;
                    put_u32(&mut b, e + 8, value, le)?;
                }
                _ => {}
            }
        }
    }

    let ifd1 = u32_at(&b, next_field, le)? as usize;
    put_u32(&mut b, next_field, 0, le)?;
    if ifd1 != 0 {
        zero_thumbnail(&mut b, ifd1, le);
        // Drop the dead bytes too when nothing live sits beyond the data we still use.
        if let Some(extent) = ifd_extent(&b, ifd0, le, &mut HashSet::new()) {
            if extent <= ifd1 {
                b.truncate(extent);
            }
        }
    }
    Some(b)
}

/// The byte ranges of the IFD at `off`: its table and out-of-line values.
fn ifd_ranges(b: &[u8], off: usize, le: bool) -> Option<Vec<(usize, usize)>> {
    let (entries, next_field) = ifd_entries(b, off, le)?;
    let mut ranges = vec![(off, next_field + 4)];
    for e in entries {
        let size = type_size(u16_at(b, e + 2, le)?).saturating_mul(u32_at(b, e + 4, le)? as usize);
        if size > 4 {
            let start = u32_at(b, e + 8, le)? as usize;
            ranges.push((start, start.saturating_add(size)));
        }
    }
    Some(ranges)
}

/// `tiff` without location: the GPS IFD becomes an empty one (its table and values zeroed) and
/// the MakerNote's bytes are zeroed with its count set to 0. `None` if the TIFF is malformed.
pub fn strip_location(tiff: &[u8]) -> Option<Vec<u8>> {
    let le = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let mut b = tiff.to_vec();
    let ifd0 = u32_at(&b, 4, le)? as usize;
    let (entries, _) = ifd_entries(&b, ifd0, le)?;
    let mut zero = Vec::new();
    for &e in &entries {
        match u16_at(&b, e, le)? {
            TAG_GPS_IFD => {
                let gps = u32_at(&b, e + 8, le)? as usize;
                // Zeroed, the table reads as an IFD with no entries and no next IFD.
                zero.extend(ifd_ranges(&b, gps, le)?);
            }
            TAG_EXIF_IFD => {
                let off = u32_at(&b, e + 8, le)? as usize;
                let (sub, _) = ifd_entries(&b, off, le)?;
                for s in sub {
                    if u16_at(&b, s, le)? != TAG_MAKER_NOTE {
                        continue;
                    }
                    let size = type_size(u16_at(&b, s + 2, le)?).saturating_mul(u32_at(&b, s + 4, le)? as usize);
                    if size > 4 {
                        let start = u32_at(&b, s + 8, le)? as usize;
                        zero.push((start, start.saturating_add(size)));
                    }
                    put_u32(&mut b, s + 4, 0, le)?;
                    put_u32(&mut b, s + 8, 0, le)?;
                }
            }
            _ => {}
        }
    }
    for (start, end) in zero {
        let end = end.min(b.len());
        if start < end {
            b[start..end].fill(0);
        }
    }
    Some(b)
}

/// Applies `mode` to metadata about to be written (EXIF already patched). Anything that cannot
/// be cleaned is left out rather than copied.
pub fn apply_mode(meta: &mut SourceMeta, mode: MetadataMode) {
    match mode {
        MetadataMode::Keep => {}
        MetadataMode::None => {
            meta.exif = None;
            meta.xmp = None;
        }
        MetadataMode::NoLocation => {
            meta.exif = meta.exif.take().and_then(|t| {
                let out = strip_location(&t);
                if out.is_none() {
                    eprintln!("lumen: EXIF could not be cleaned of its location; left out");
                }
                out
            });
            if meta.xmp.as_deref().is_some_and(|x| find(x, b"GPS").is_some()) {
                meta.xmp = None;
            }
        }
    }
}

/// The lossless JPEG path copies the source's segments as they are: `mode` applied to them.
/// None drops EXIF, XMP, IPTC (APP13) and comments; NoLocation cleans the EXIF and drops an XMP
/// with GPS in it. JFIF (APP0), ICC (APP2) and Adobe (APP14, it decides the colour decoding) stay.
pub fn apply_mode_to_jpeg(jpeg: &mut Jpeg, mode: MetadataMode) {
    let is_xmp = |s: &JpegSegment| s.marker() == markers::APP1 && s.contents().starts_with(XMP_HEADER);
    match mode {
        MetadataMode::Keep => {}
        MetadataMode::None => {
            jpeg.set_exif(None);
            jpeg.segments_mut()
                .retain(|s| !(s.marker() == markers::APP1 || s.marker() == markers::APP13 || s.marker() == markers::COM));
        }
        MetadataMode::NoLocation => {
            let cleaned = jpeg.exif().and_then(|t| {
                let out = strip_location(&t);
                if out.is_none() {
                    eprintln!("lumen: EXIF could not be cleaned of its location; left out");
                }
                out
            });
            jpeg.set_exif(cleaned.map(Bytes::from));
            jpeg.segments_mut().retain(|s| !(is_xmp(s) && find(s.contents(), b"GPS").is_some()));
        }
    }
}

/// Adds the source's metadata to freshly encoded `bytes`. The caller passes EXIF already run
/// through [`patch_exif`]. The ICC profile is copied only when [`rgb_icc`] holds. JXL (which
/// takes metadata at encode time) and BMP are returned unchanged.
pub fn embed(bytes: Vec<u8>, format: OutputFormat, meta: &SourceMeta) -> Result<Vec<u8>, MediaError> {
    let icc = meta.icc.as_deref().filter(|p| {
        let ok = rgb_icc(p);
        if !ok {
            eprintln!("lumen: skipping non-RGB ICC profile");
        }
        ok
    });
    let exif = meta.exif.as_deref();
    let parse_err = |what: &str, e: img_parts::Error| MediaError::Io(format!("embed metadata into {what}: {e}"));

    match format {
        OutputFormat::Jpeg => {
            let mut jpeg = Jpeg::from_bytes(Bytes::from(bytes)).map_err(|e| parse_err("JPEG", e))?;
            jpeg.set_exif(exif.map(Bytes::copy_from_slice));
            jpeg.set_icc_profile(icc.map(Bytes::copy_from_slice));
            if exif.is_some() && jpeg.exif().is_none() {
                eprintln!("lumen: EXIF block too large for a JPEG segment; dropped");
            }
            if icc.is_some() && jpeg.icc_profile().is_none() {
                eprintln!("lumen: ICC profile too large for JPEG segments; dropped");
            }
            if let Some(xmp) = meta.xmp.as_deref() {
                if XMP_HEADER.len() + xmp.len() > JPEG_SEGMENT_MAX {
                    eprintln!("lumen: XMP packet of {} bytes does not fit a JPEG segment; dropped", xmp.len());
                } else {
                    let mut contents = XMP_HEADER.to_vec();
                    contents.extend_from_slice(xmp);
                    let segments = jpeg.segments_mut();
                    let is_meta = |s: &JpegSegment| {
                        let c = s.contents();
                        (s.marker() == markers::APP1 && c.starts_with(b"Exif\0\0"))
                            || (s.marker() == markers::APP2 && c.starts_with(b"ICC_PROFILE\0"))
                    };
                    let pos = match segments.iter().rposition(is_meta) {
                        Some(i) => i + 1,
                        None => segments.iter().position(|s| s.marker() != markers::APP0).unwrap_or(segments.len()),
                    };
                    segments.insert(pos, JpegSegment::new_with_contents(markers::APP1, Bytes::from(contents)));
                }
            }
            Ok(jpeg.encoder().bytes().to_vec())
        }
        OutputFormat::Png => {
            let mut png = img_parts::png::Png::from_bytes(Bytes::from(bytes)).map_err(|e| parse_err("PNG", e))?;
            png.set_exif(exif.map(Bytes::copy_from_slice));
            png.set_icc_profile(icc.map(Bytes::copy_from_slice));
            Ok(png.encoder().bytes().to_vec())
        }
        OutputFormat::Webp | OutputFormat::WebpLossless => {
            let mut webp = img_parts::webp::WebP::from_bytes(Bytes::from(bytes)).map_err(|e| parse_err("WEBP", e))?;
            webp.set_exif(exif.map(Bytes::copy_from_slice));
            webp.set_icc_profile(icc.map(Bytes::copy_from_slice));
            Ok(webp.encoder().bytes().to_vec())
        }
        OutputFormat::Jxl | OutputFormat::Bmp => Ok(bytes),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::edit::encode::{encode, EncodeMeta};
    use image::{Rgba, RgbaImage};

    const DTO: &[u8; 20] = b"2024:05:06 07:08:09\0";

    /// TIFF with IFD0 {Orientation 6, ExifIFD ptr}, Exif IFD {DateTimeOriginal, PixelX LONG,
    /// PixelY SHORT} and an IFD1 followed by fake thumbnail bytes.
    fn rich_tiff(le: bool) -> Vec<u8> {
        let w16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&if le { x.to_le_bytes() } else { x.to_be_bytes() });
        let w32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&if le { x.to_le_bytes() } else { x.to_be_bytes() });
        let mut v = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
        w32(&mut v, 8);
        // IFD0 at 8: 2 entries -> 2 + 24 + 4 = 30 bytes, ends at 38.
        w16(&mut v, 2);
        w16(&mut v, TAG_ORIENTATION);
        w16(&mut v, 3);
        w32(&mut v, 1);
        w16(&mut v, 6);
        w16(&mut v, 0);
        w16(&mut v, TAG_EXIF_IFD);
        w16(&mut v, 4);
        w32(&mut v, 1);
        w32(&mut v, 38);
        w32(&mut v, 100); // IFD1 after the Exif IFD and its string
        // Exif IFD at 38: 3 entries -> 2 + 36 + 4 = 42, ends at 80; string at 80..100.
        w16(&mut v, 3);
        w16(&mut v, 0x9003);
        w16(&mut v, 2);
        w32(&mut v, 20);
        w32(&mut v, 80);
        w16(&mut v, TAG_PIXEL_X);
        w16(&mut v, 4);
        w32(&mut v, 1);
        w32(&mut v, 4000);
        w16(&mut v, TAG_PIXEL_Y);
        w16(&mut v, 3);
        w32(&mut v, 1);
        w16(&mut v, 3000);
        w16(&mut v, 0);
        w32(&mut v, 0);
        v.extend_from_slice(DTO);
        // IFD1 at 100: one entry (Compression=6), no next, then thumbnail bytes.
        w16(&mut v, 1);
        w16(&mut v, 0x0103);
        w16(&mut v, 3);
        w32(&mut v, 1);
        w16(&mut v, 6);
        w16(&mut v, 0);
        w32(&mut v, 0);
        v.extend_from_slice(&[0xAB; 50]);
        v
    }

    fn exif_of(bytes: &[u8]) -> exif::Exif {
        exif::Reader::new().read_from_container(&mut std::io::Cursor::new(bytes)).expect("exif parses")
    }

    fn orientation(e: &exif::Exif) -> u32 {
        e.get_field(exif::Tag::Orientation, exif::In::PRIMARY).unwrap().value.get_uint(0).unwrap()
    }

    fn flat(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba([90, 120, 200, 255]))
    }

    fn tmp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lumen-meta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn rgb_profile() -> Vec<u8> {
        let mut p = vec![0u8; 128];
        p[..4].copy_from_slice(&128u32.to_be_bytes());
        p[16..20].copy_from_slice(b"RGB ");
        p[36..40].copy_from_slice(b"acsp");
        p
    }

    #[test]
    fn patch_exif_little_and_big_endian() {
        for le in [true, false] {
            let src = rich_tiff(le);
            let out = patch_exif(&src, 640, 480).expect("patched");
            let (entries, next) = ifd_entries(&out, 8, le).unwrap();
            assert_eq!(u16_at(&out, entries[0] + 8, le), Some(1), "orientation le={le}");
            assert_eq!(u32_at(&out, next, le), Some(0), "IFD1 cut le={le}");
            let (sub, _) = ifd_entries(&out, 38, le).unwrap();
            assert_eq!(u32_at(&out, sub[1] + 8, le), Some(640), "PixelX le={le}");
            assert_eq!(u16_at(&out, sub[2] + 8, le), Some(480), "PixelY le={le}");
            assert!(out.len() < src.len(), "thumbnail bytes dropped le={le}");
            assert_eq!(&out[80..100], DTO);
        }
    }

    #[test]
    fn patch_exif_widens_short_dimension() {
        let out = patch_exif(&rich_tiff(true), 640, 70_000).unwrap();
        let (sub, _) = ifd_entries(&out, 38, true).unwrap();
        assert_eq!(u16_at(&out, sub[2] + 2, true), Some(TYPE_LONG));
        assert_eq!(u32_at(&out, sub[2] + 8, true), Some(70_000));
    }

    #[test]
    fn patch_exif_survives_hostile_self_references() {
        let mut v = b"II*\0\x08\0\0\0".to_vec();
        let n = 5000u16;
        v.extend_from_slice(&n.to_le_bytes());
        for _ in 0..n {
            v.extend_from_slice(&TAG_EXIF_IFD.to_le_bytes());
            v.extend_from_slice(&TYPE_LONG.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&8u32.to_le_bytes()); // points back at IFD0
        }
        let ifd1 = (v.len() + 4) as u32;
        v.extend_from_slice(&ifd1.to_le_bytes());
        v.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // empty IFD1
        let start = std::time::Instant::now();
        let out = patch_exif(&v, 10, 10).expect("sane result");
        assert!(start.elapsed() < std::time::Duration::from_millis(100), "{:?}", start.elapsed());
        assert!(out.len() <= v.len());
    }

    #[test]
    fn patch_exif_zeroes_thumbnail_stored_before_maker_note() {
        let mut v = b"MM\0*\0\0\0\x08".to_vec();
        let w16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_be_bytes());
        let w32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_be_bytes());
        // IFD0 at 8 (ends 38): Orientation, ExifIFD -> 38, next -> IFD1 at 56.
        w16(&mut v, 2);
        for (tag, ty, val) in [(TAG_ORIENTATION, 3u16, 6u32 << 16), (TAG_EXIF_IFD, 4, 38)] {
            w16(&mut v, tag);
            w16(&mut v, ty);
            w32(&mut v, 1);
            w32(&mut v, val);
        }
        w32(&mut v, 56);
        // Exif IFD at 38 (ends 56): MakerNote, 16 bytes at 126.
        w16(&mut v, 1);
        w16(&mut v, 0x927C);
        w16(&mut v, 7);
        w32(&mut v, 16);
        w32(&mut v, 126);
        w32(&mut v, 0);
        // IFD1 at 56 (ends 86): thumbnail offset 86, length 40.
        w16(&mut v, 2);
        for (tag, val) in [(0x0201u16, 86u32), (0x0202, 40)] {
            w16(&mut v, tag);
            w16(&mut v, 4);
            w32(&mut v, 1);
            w32(&mut v, val);
        }
        w32(&mut v, 0);
        v.extend_from_slice(&[0xCD; 40]);
        v.extend_from_slice(&[0x11; 16]);
        assert_eq!(v.len(), 142);
        let out = patch_exif(&v, 4, 4).unwrap();
        assert_eq!(out.len(), v.len(), "MakerNote lies beyond the thumbnail, so nothing is truncated");
        assert!(!out.windows(4).any(|w| w == [0xCD; 4]), "thumbnail bytes survive");
        assert_eq!(&out[126..], &[0x11; 16]);
    }

    #[test]
    fn patch_exif_rejects_non_short_orientation() {
        let mut v = rich_tiff(true);
        put_u16(&mut v, 12, TYPE_LONG, true).unwrap();
        assert_eq!(patch_exif(&v, 1, 1), None);
        let mut v = rich_tiff(false);
        put_u32(&mut v, 14, 2, false).unwrap(); // count 2
        assert_eq!(patch_exif(&v, 1, 1), None);
    }

    #[test]
    fn patch_exif_rejects_garbage() {
        assert_eq!(patch_exif(b"nope", 1, 1), None);
        assert_eq!(patch_exif(b"II*\0\x08\0\0\0\xff\xff", 1, 1), None);
        assert_eq!(patch_exif(b"", 1, 1), None);
    }

    /// IFD0 (Orientation, Exif IFD, GPS IFD); Exif IFD (DateTimeOriginal, a 16-byte MakerNote);
    /// GPS IFD (GPSLatitudeRef "N", GPSLatitude 3 rationals).
    pub(crate) fn gps_tiff(le: bool) -> Vec<u8> {
        let w16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&if le { x.to_le_bytes() } else { x.to_be_bytes() });
        let w32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&if le { x.to_le_bytes() } else { x.to_be_bytes() });
        let entry = |v: &mut Vec<u8>, tag: u16, ty: u16, count: u32, value: u32| {
            w16(v, tag);
            w16(v, ty);
            w32(v, count);
            w32(v, value);
        };
        let mut v = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
        w32(&mut v, 8);
        // IFD0 at 8: 3 entries, ends at 50.
        w16(&mut v, 3);
        w16(&mut v, TAG_ORIENTATION);
        w16(&mut v, 3);
        w32(&mut v, 1);
        w16(&mut v, 1);
        w16(&mut v, 0);
        entry(&mut v, TAG_EXIF_IFD, 4, 1, 50);
        entry(&mut v, TAG_GPS_IFD, 4, 1, 116);
        w32(&mut v, 0);
        // Exif IFD at 50: 2 entries, ends at 80; DTO at 80..100, MakerNote at 100..116.
        w16(&mut v, 2);
        entry(&mut v, 0x9003, 2, 20, 80);
        entry(&mut v, TAG_MAKER_NOTE, 7, 16, 100);
        w32(&mut v, 0);
        v.extend_from_slice(DTO);
        v.extend_from_slice(&[0x5A; 16]);
        // GPS IFD at 116: 2 entries, ends at 146; latitude at 146..170.
        w16(&mut v, 2);
        w16(&mut v, 0x0001);
        w16(&mut v, 2);
        w32(&mut v, 2);
        v.extend_from_slice(b"N\0\0\0");
        entry(&mut v, 0x0002, 5, 3, 146);
        w32(&mut v, 0);
        for (n, d) in [(55u32, 1u32), (40, 1), (1234, 100)] {
            w32(&mut v, n);
            w32(&mut v, d);
        }
        v
    }

    #[test]
    fn location_is_removed_and_the_rest_kept() {
        for le in [true, false] {
            let src = gps_tiff(le);
            let with_exif = |tiff: &[u8]| {
                let jpeg = encode(&flat(8, 8), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
                embed(jpeg, OutputFormat::Jpeg, &SourceMeta { exif: Some(tiff.to_vec()), ..SourceMeta::default() }).unwrap()
            };
            let before = exif_of(&with_exif(&src));
            assert!(before.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY).is_some(), "fixture has GPS");
            let out = strip_location(&src).expect("well-formed");
            assert_eq!(out.len(), src.len());
            let e = exif_of(&with_exif(&out));
            assert!(e.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY).is_none(), "le={le}");
            assert!(e.get_field(exif::Tag::GPSLatitudeRef, exif::In::PRIMARY).is_none(), "le={le}");
            assert!(e
                .get_field(exif::Tag::MakerNote, exif::In::PRIMARY)
                .is_none_or(|f| matches!(&f.value, exif::Value::Undefined(b, _) if b.is_empty())));
            assert!(!out.windows(4).any(|w| w == [0x5A; 4]), "maker note bytes zeroed");
            let dto = e.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY).expect("kept");
            assert_eq!(dto.display_value().to_string(), "2024-05-06 07:08:09");
        }
        assert_eq!(strip_location(b"nope"), None);
        // No GPS at all: unchanged.
        let rich = rich_tiff(true);
        assert_eq!(strip_location(&rich), Some(rich));
    }

    #[test]
    fn metadata_modes() {
        let full = || SourceMeta {
            exif: Some(gps_tiff(true)),
            xmp: Some(br#"<rdf:Description exif:GPSLatitude="55,40.2N"/>"#.to_vec()),
            icc: Some(rgb_profile()),
        };
        let mut m = full();
        apply_mode(&mut m, MetadataMode::Keep);
        assert_eq!((m.exif, m.xmp, m.icc), (full().exif, full().xmp, full().icc));
        let mut m = full();
        apply_mode(&mut m, MetadataMode::None);
        assert!(m.exif.is_none() && m.xmp.is_none());
        assert_eq!(m.icc, Some(rgb_profile()), "the colour profile stays");
        let mut m = full();
        apply_mode(&mut m, MetadataMode::NoLocation);
        assert_eq!(m.exif, strip_location(&gps_tiff(true)));
        assert!(m.xmp.is_none(), "an XMP with GPS in it is left out");
        let mut m = SourceMeta { xmp: Some(b"<x:xmpmeta rating=\"3\"/>".to_vec()), ..full() };
        apply_mode(&mut m, MetadataMode::NoLocation);
        assert!(m.xmp.is_some());
    }

    #[test]
    fn modes_on_a_copied_jpeg() {
        let jpeg = encode(&flat(16, 16), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
        let meta = SourceMeta {
            exif: Some(gps_tiff(false)),
            xmp: Some(br#"<rdf:Description exif:GPSLongitude="12,30E"/>"#.to_vec()),
            icc: Some(rgb_profile()),
        };
        let mut src = Jpeg::from_bytes(Bytes::from(embed(jpeg, OutputFormat::Jpeg, &meta).unwrap())).unwrap();
        src.segments_mut().push(JpegSegment::new_with_contents(markers::COM, Bytes::from_static(b"shot at home")));
        let segments = |j: &Jpeg| j.segments().iter().map(|s| s.marker()).collect::<Vec<_>>();

        let mut keep = src.clone();
        apply_mode_to_jpeg(&mut keep, MetadataMode::Keep);
        assert_eq!(segments(&keep), segments(&src));

        let mut no_loc = src.clone();
        apply_mode_to_jpeg(&mut no_loc, MetadataMode::NoLocation);
        let bytes = no_loc.clone().encoder().bytes().to_vec();
        assert!(exif_of(&bytes).get_field(exif::Tag::GPSLongitude, exif::In::PRIMARY).is_none());
        assert!(!no_loc.segments().iter().any(|s| s.contents().starts_with(XMP_HEADER)));
        assert!(no_loc.icc_profile().is_some());

        let mut none = src.clone();
        apply_mode_to_jpeg(&mut none, MetadataMode::None);
        assert!(none.exif().is_none());
        assert!(!segments(&none).iter().any(|&m| m == markers::APP1 || m == markers::COM));
        assert!(none.icc_profile().is_some());
        let bytes = none.clone().encoder().bytes().to_vec();
        assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgba8().dimensions(), (16, 16));
    }

    #[test]
    fn jpeg_embed_roundtrip() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit/orient6.jpg");
        let fixture_meta = read_meta(&fixture);
        assert_eq!(orientation(&exif_of(&std::fs::read(&fixture).unwrap())), 6);
        assert!(fixture_meta.exif.is_some());
        // The shared fixture has no DateTimeOriginal, so patch a richer TIFF instead.
        let meta = SourceMeta {
            exif: patch_exif(&rich_tiff(false), 32, 32),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            icc: Some(rgb_profile()),
        };
        let jpeg = encode(&flat(32, 32), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
        let out = embed(jpeg, OutputFormat::Jpeg, &meta).unwrap();
        let e = exif_of(&out);
        assert_eq!(orientation(&e), 1);
        let dto = e.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY).expect("DateTimeOriginal kept");
        assert_eq!(dto.display_value().to_string(), "2024-05-06 07:08:09");
        assert!(e.get_field(exif::Tag::Compression, exif::In::THUMBNAIL).is_none());
        assert_eq!(image::load_from_memory(&out).unwrap().to_rgba8().dimensions(), (32, 32));
        let back = read_meta(&tmp("roundtrip.jpg", &out));
        assert_eq!(back.xmp.as_deref(), Some(&b"<x:xmpmeta/>"[..]));
        assert_eq!(back.icc, meta.icc);
    }

    #[test]
    fn xmp_orientation_is_reset_in_attribute_and_element_form() {
        let attr = br#"<rdf:Description tiff:Make="X" tiff:Orientation="6" exif:PixelXDimension="40"/>"#;
        assert_eq!(
            reset_xmp_orientation(attr),
            br#"<rdf:Description tiff:Make="X" tiff:Orientation="1" exif:PixelXDimension="40"/>"#.to_vec()
        );
        let spaced = b"<x tiff:Orientation = ' 8 '/>";
        assert_eq!(reset_xmp_orientation(spaced), b"<x tiff:Orientation = ' 1 '/>".to_vec());
        let elem = b"<a><tiff:Orientation>6</tiff:Orientation><tiff:Orientation>\n 3 \n</tiff:Orientation></a>";
        assert_eq!(
            reset_xmp_orientation(elem),
            b"<a><tiff:Orientation>1</tiff:Orientation><tiff:Orientation>\n 1 \n</tiff:Orientation></a>".to_vec()
        );
        // Left alone: other names, non-numeric values, empty elements, no orientation at all.
        for same in [
            &b"<x tiff:OrientationX=\"6\" my:tiff:Orientation=\"6\"/>"[..],
            b"<x tiff:Orientation=\"top\"/>",
            b"<tiff:Orientation/>",
            b"<x:xmpmeta/>",
            b"tiff:Orientation",
        ] {
            assert_eq!(reset_xmp_orientation(same), same.to_vec(), "{}", String::from_utf8_lossy(same));
        }
    }

    #[test]
    fn jpeg_xmp_segment_is_fixed_or_dropped() {
        let meta = SourceMeta { exif: None, xmp: Some(br#"<d tiff:Orientation="6"/>"#.to_vec()), icc: None };
        let jpeg = encode(&flat(8, 8), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
        let with_xmp = embed(jpeg, OutputFormat::Jpeg, &meta).unwrap();
        let mut j = Jpeg::from_bytes(Bytes::from(with_xmp.clone())).unwrap();
        fix_jpeg_xmp(&mut j, true);
        assert_eq!(jpeg_xmp(&j).as_deref(), Some(&br#"<d tiff:Orientation="1"/>"#[..]));
        let mut j = Jpeg::from_bytes(Bytes::from(with_xmp)).unwrap();
        fix_jpeg_xmp(&mut j, false);
        assert_eq!(jpeg_xmp(&j), None);
        assert!(image::load_from_memory(&j.encoder().bytes()).is_ok());
    }

    #[test]
    fn png_and_webp_embed_exif() {
        let meta = SourceMeta { exif: patch_exif(&rich_tiff(true), 16, 16), xmp: None, icc: None };
        for (format, name) in [(OutputFormat::Png, "e.png"), (OutputFormat::Webp, "e.webp")] {
            let bytes = encode(&flat(16, 16), format, 90, &EncodeMeta::default()).unwrap();
            let out = embed(bytes, format, &meta).unwrap();
            let read = read_meta(&tmp(name, &out));
            let tiff = read.exif.unwrap_or_else(|| panic!("{format:?} has EXIF"));
            let e = exif::Reader::new().read_raw(tiff).unwrap();
            assert_eq!(orientation(&e), 1, "{format:?}");
            assert!(image::load_from_memory(&out).is_ok(), "{format:?} still decodes");
        }
    }

    #[test]
    fn icc_is_copied_for_jpeg() {
        let icc = rgb_profile();
        let meta = SourceMeta { exif: None, xmp: None, icc: Some(icc.clone()) };
        let bytes = encode(&flat(16, 16), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
        let out = embed(bytes, OutputFormat::Jpeg, &meta).unwrap();
        assert_eq!(read_meta(&tmp("icc.jpg", &out)).icc, Some(icc));
    }

    #[test]
    fn icc_is_copied_for_png_and_webp() {
        let icc = rgb_profile();
        let meta = SourceMeta { exif: None, xmp: None, icc: Some(icc.clone()) };
        for (format, name) in [(OutputFormat::Png, "icc.png"), (OutputFormat::Webp, "icc.webp")] {
            let bytes = encode(&flat(16, 16), format, 90, &EncodeMeta::default()).unwrap();
            let out = embed(bytes, format, &meta).unwrap();
            assert_eq!(read_meta(&tmp(name, &out)).icc, Some(icc.clone()), "{format:?}");
        }
    }

    #[test]
    fn heif_family_reads_icc_through_wic() {
        for (name, wic) in [("a.avif", true), ("a.HEIC", true), ("a.heif", true), ("a.jpg", false), ("a.png", false)] {
            assert_eq!(icc_via_wic(Path::new(name)), wic, "{name}");
        }
        // WIC hands out an embedded profile (WIC sniffs the content, so a JPEG stands in for a
        // HEIF here: there is no HEIC fixture and sample.avif has no profile).
        let icc = rgb_profile();
        let meta = SourceMeta { exif: None, xmp: None, icc: Some(icc.clone()) };
        let bytes = encode(&flat(16, 16), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
        let jpeg = embed(bytes, OutputFormat::Jpeg, &meta).unwrap();
        assert_eq!(crate::wic::icc_profile(&tmp("wic-icc.jpg", &jpeg)).unwrap(), Some(icc.clone()));
        assert_eq!(read_meta(&tmp("wic-icc.avif", &jpeg)).icc, Some(icc));
        // The real AVIF fixture: no profile, no error.
        let avif = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.avif");
        assert_eq!(read_meta(&avif).icc, None);
    }

    #[test]
    fn cmyk_icc_is_not_embedded() {
        let mut cmyk = rgb_profile();
        cmyk[16..20].copy_from_slice(b"CMYK");
        assert!(!rgb_icc(&cmyk));
        assert!(rgb_icc(&rgb_profile()));
        assert!(!rgb_icc(b"short"));
        let meta = SourceMeta { exif: None, xmp: None, icc: Some(cmyk) };
        let bytes = encode(&flat(16, 16), OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap();
        let out = embed(bytes, OutputFormat::Jpeg, &meta).unwrap();
        assert_eq!(read_meta(&tmp("cmyk.jpg", &out)).icc, None);
    }

    #[test]
    fn bmp_and_jxl_are_unchanged() {
        let meta = SourceMeta {
            exif: patch_exif(&rich_tiff(true), 8, 8),
            xmp: Some(b"x".to_vec()),
            icc: Some(rgb_profile()),
        };
        for format in [OutputFormat::Bmp, OutputFormat::Jxl] {
            let bytes = encode(&flat(8, 8), format, 90, &EncodeMeta::default()).unwrap();
            assert_eq!(embed(bytes.clone(), format, &meta).unwrap(), bytes);
        }
    }
}
