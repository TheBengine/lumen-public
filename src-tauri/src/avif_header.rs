//! The size of an AVIF (or HEIF) image read from its ISO-BMFF boxes, in pure Rust: the viewer
//! needs it before it decides how to show the file, and WebView2 shows AVIF without the Windows
//! AV1 codec, so the header must not need that codec either.
//!
//! Read: `meta` > `pitm` (the primary item), `iprp` > `ipco` (properties) and `ipma` (which item
//! has which). The primary item's `ispe` is its size; `clap` (clean aperture) and `irot`
//! (rotation) change the size it is shown at, applied in the order the item lists them. Alpha is
//! an auxiliary image with an alpha `auxC` type.
//!
//! No Tauri dependency.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::MediaError;

/// Largest `meta` box read (real ones are a few KB; big Exif/XMP blocks live in `mdat`).
const MAX_META: u64 = 16 * 1024 * 1024;
/// Top-level boxes looked at before `meta` (a real file has `ftyp` then `meta`).
const MAX_TOP_BOXES: usize = 64;

/// Size as shown and whether there is an alpha plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AvifSize {
    pub w: u32,
    pub h: u32,
    pub alpha: bool,
}

fn bad(what: &str) -> MediaError {
    MediaError::Decode(format!("avif header: {what}"))
}

pub(crate) fn avif_size(path: &Path) -> Result<AvifSize, MediaError> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut at = 0u64;
    for _ in 0..MAX_TOP_BOXES {
        if at + 8 > len {
            break;
        }
        f.seek(SeekFrom::Start(at))?;
        let mut head = [0u8; 16];
        f.read_exact(&mut head[..8]).map_err(|_| bad("short box"))?;
        let size32 = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
        let (size, header) = match size32 {
            0 => (len - at, 8),
            1 => {
                f.read_exact(&mut head[8..16]).map_err(|_| bad("short box"))?;
                (u64::from_be_bytes(head[8..16].try_into().expect("8 bytes")), 16)
            }
            n => (n, 8),
        };
        if size < header || at + size > len {
            return Err(bad("box past the end of the file"));
        }
        if &head[4..8] == b"meta" {
            let body = size - header;
            if body > MAX_META {
                return Err(bad("meta box too large"));
            }
            let mut meta = vec![0u8; body as usize];
            f.read_exact(&mut meta).map_err(|_| bad("short meta box"))?;
            return parse_meta(&meta);
        }
        at += size;
    }
    Err(bad("no meta box"))
}

/// A box: its type and body.
type Bx<'a> = ([u8; 4], &'a [u8]);

/// The child boxes of `data`.
fn boxes(mut data: &[u8]) -> Result<Vec<Bx<'_>>, MediaError> {
    let mut out = Vec::new();
    while data.len() >= 8 {
        let size32 = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as u64;
        let kind = [data[4], data[5], data[6], data[7]];
        let (size, header) = match size32 {
            0 => (data.len() as u64, 8),
            1 if data.len() >= 16 => (u64::from_be_bytes(data[8..16].try_into().expect("8 bytes")), 16),
            1 => return Err(bad("short box")),
            n => (n, 8),
        };
        if size < header as u64 || size > data.len() as u64 {
            return Err(bad("box past its parent"));
        }
        out.push((kind, &data[header..size as usize]));
        data = &data[size as usize..];
    }
    Ok(out)
}

fn u16_at(d: &[u8], i: usize) -> Result<u16, MediaError> {
    d.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or_else(|| bad("short box"))
}

fn u32_at(d: &[u8], i: usize) -> Result<u32, MediaError> {
    d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| bad("short box"))
}

/// The body of the `meta` full box.
fn parse_meta(meta: &[u8]) -> Result<AvifSize, MediaError> {
    let children = boxes(meta.get(4..).ok_or_else(|| bad("short meta box"))?)?;
    let mut primary = None;
    let mut props: Vec<Bx> = Vec::new();
    // (item, property indices in order, 1-based).
    let mut assoc: Vec<(u32, Vec<u16>)> = Vec::new();
    for (kind, body) in children {
        match &kind {
            b"pitm" => {
                let version = *body.first().ok_or_else(|| bad("short pitm"))?;
                primary = Some(if version == 0 { u16_at(body, 4)? as u32 } else { u32_at(body, 4)? });
            }
            b"iprp" => {
                for (k, b) in boxes(body)? {
                    match &k {
                        b"ipco" => props = boxes(b)?,
                        b"ipma" => assoc.extend(parse_ipma(b)?),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let primary = primary.ok_or_else(|| bad("no primary item"))?;
    let prop = |i: u16| props.get((i as usize).wrapping_sub(1));
    let mut size = None;
    for (_, list) in assoc.iter().filter(|(item, _)| *item == primary) {
        for &i in list {
            let Some((kind, body)) = prop(i) else { return Err(bad("property index out of range")) };
            match kind {
                b"ispe" => size = Some((u32_at(body, 4)?, u32_at(body, 8)?)),
                b"clap" if size.is_some() => {
                    let (wn, wd, hn, hd) = (u32_at(body, 0)?, u32_at(body, 4)?, u32_at(body, 8)?, u32_at(body, 12)?);
                    if wd > 0 && hd > 0 && wn / wd > 0 && hn / hd > 0 {
                        size = Some((wn / wd, hn / hd));
                    }
                }
                // A quarter or three-quarter turn.
                b"irot" if body.first().is_some_and(|a| a & 1 == 1) => size = size.map(|(w, h)| (h, w)),
                _ => {}
            }
        }
    }
    let (w, h) = size.ok_or_else(|| bad("the primary image has no size"))?;
    if w == 0 || h == 0 {
        return Err(bad("no size"));
    }
    let alpha = props.iter().any(|(kind, body)| kind == b"auxC" && is_alpha_type(body.get(4..).unwrap_or_default()));
    Ok(AvifSize { w, h, alpha })
}

/// `auxC`'s type: AV1 and HEVC spell the alpha plane differently.
fn is_alpha_type(urn: &[u8]) -> bool {
    let urn = urn.split(|&b| b == 0).next().unwrap_or_default();
    urn == b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha" || urn == b"urn:mpeg:hevc:2015:auxid:1"
}

fn parse_ipma(b: &[u8]) -> Result<Vec<(u32, Vec<u16>)>, MediaError> {
    let version = *b.first().ok_or_else(|| bad("short ipma"))?;
    let wide = b.get(3).ok_or_else(|| bad("short ipma"))? & 1 == 1;
    let count = u32_at(b, 4)?;
    let mut i = 8;
    let mut out = Vec::new();
    for _ in 0..count {
        let item = if version < 1 {
            i += 2;
            u16_at(b, i - 2)? as u32
        } else {
            i += 4;
            u32_at(b, i - 4)?
        };
        let n = *b.get(i).ok_or_else(|| bad("short ipma"))?;
        i += 1;
        let mut list = Vec::with_capacity(n as usize);
        for _ in 0..n {
            if wide {
                list.push(u16_at(b, i)? & 0x7fff);
                i += 2;
            } else {
                list.push((*b.get(i).ok_or_else(|| bad("short ipma"))? & 0x7f) as u16);
                i += 1;
            }
        }
        out.push((item, list));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
        let mut b = vec![version];
        b.extend_from_slice(&flags.to_be_bytes()[1..]);
        b.extend_from_slice(body);
        bx(kind, &b)
    }

    /// An AVIF of only boxes (no image data): primary item 1 with `props`, listed in that order;
    /// item 2 with the rest. Enough for the header read.
    pub(crate) fn file(props: &[Vec<u8>], primary_props: &[u8]) -> Vec<u8> {
        let ipco = bx(b"ipco", &props.concat());
        let mut ipma = 1u32.to_be_bytes().to_vec();
        ipma.extend_from_slice(&1u16.to_be_bytes());
        ipma.push(primary_props.len() as u8);
        ipma.extend(primary_props.iter().map(|i| i | 0x80));
        let iprp = bx(b"iprp", &[ipco, full(b"ipma", 0, 0, &ipma)].concat());
        let meta = full(b"meta", 0, 0, &[full(b"hdlr", 0, 0, &[0; 20]), full(b"pitm", 0, 0, &1u16.to_be_bytes()), iprp].concat());
        let ftyp = bx(b"ftyp", b"avif\0\0\0\0avifmif1");
        [ftyp, meta, bx(b"mdat", &[0; 4])].concat()
    }

    pub(crate) fn ispe(w: u32, h: u32) -> Vec<u8> {
        full(b"ispe", 0, 0, &[w.to_be_bytes(), h.to_be_bytes()].concat())
    }

    fn write(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.avif");
        std::fs::write(&p, bytes).unwrap();
        (dir, p)
    }

    #[test]
    fn reads_the_primary_items_size_rotation_and_crop() {
        let (_d, p) = write(&file(&[ispe(640, 480)], &[1]));
        assert_eq!(avif_size(&p).unwrap(), AvifSize { w: 640, h: 480, alpha: false });
        let irot = bx(b"irot", &[1]);
        let (_d, p) = write(&file(&[ispe(640, 480), irot.clone()], &[1, 2]));
        assert_eq!((avif_size(&p).unwrap().w, avif_size(&p).unwrap().h), (480, 640));
        // Crop to 600 x 400, then turn: shown 400 x 600.
        let clap = bx(b"clap", &[600u32, 1, 400, 1, 0, 1, 0, 1].iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>());
        let (_d, p) = write(&file(&[ispe(640, 480), clap, irot], &[1, 2, 3]));
        assert_eq!((avif_size(&p).unwrap().w, avif_size(&p).unwrap().h), (400, 600));
    }

    #[test]
    fn alpha_and_other_items() {
        let aux = full(b"auxC", 0, 0, b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0");
        // The alpha plane's own size (property 2) belongs to another item: it is not the picture's.
        let (_d, p) = write(&file(&[ispe(64, 32), ispe(8, 8), aux], &[1]));
        assert_eq!(avif_size(&p).unwrap(), AvifSize { w: 64, h: 32, alpha: true });
    }

    #[test]
    fn broken_files_are_errors() {
        let (_d, p) = write(&file(&[ispe(64, 32)], &[]));
        assert!(matches!(avif_size(&p), Err(MediaError::Decode(_))), "no size for the primary item");
        let (_d, p) = write(&file(&[ispe(64, 32)], &[5]));
        assert!(matches!(avif_size(&p), Err(MediaError::Decode(_))));
        let mut cut = file(&[ispe(64, 32)], &[1]);
        cut.truncate(40);
        let (_d, p) = write(&cut);
        assert!(matches!(avif_size(&p), Err(MediaError::Decode(_))));
        let (_d, p) = write(b"\0\0\0\x0cftypavif");
        assert!(matches!(avif_size(&p), Err(MediaError::Decode(_))));
    }

    #[test]
    fn the_sample_matches_what_windows_reads() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.avif");
        let s = avif_size(&p).unwrap();
        assert_eq!((s.w, s.h), (640, 480));
    }
}
