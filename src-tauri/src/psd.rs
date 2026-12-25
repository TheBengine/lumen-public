//! Photoshop PSD and PSB: the merged picture Photoshop stores at the end of the file ("Maximize
//! compatibility", on by default), read straight from the format; layers are not composited.
//!
//! Supported: RGB, grayscale and CMYK documents at 8 or 16 bits per channel, raw or RLE
//! (PackBits) image data. The merged transparency is used only when the file says it has one
//! (a negative layer count), so a saved selection channel never turns the picture transparent.
//!
//! No Tauri dependency.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use image::RgbaImage;

use crate::error::MediaError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    pub width: u32,
    pub height: u32,
    pub channels: u16,
    pub depth: u16,
    /// 1 grayscale, 3 RGB, 4 CMYK.
    pub mode: u16,
    /// PSB (large document format): wider lengths.
    pub big: bool,
}

fn err(what: &str) -> MediaError {
    MediaError::Decode(format!("psd: {what}"))
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn read_n<R: Read>(r: &mut R, n: usize) -> Result<Vec<u8>, MediaError> {
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).map_err(|_| err("the file ends early"))?;
    Ok(b)
}

fn parse_header(h: &[u8]) -> Result<Header, MediaError> {
    if h.len() < 26 || &h[..4] != b"8BPS" {
        return Err(err("not a Photoshop file"));
    }
    let big = match be16(&h[4..6]) {
        1 => false,
        2 => true,
        v => return Err(err(&format!("version {v}"))),
    };
    let head = Header { channels: be16(&h[12..14]), height: be32(&h[14..18]), width: be32(&h[18..22]), depth: be16(&h[22..24]), mode: be16(&h[24..26]), big };
    if head.width == 0 || head.height == 0 || head.channels == 0 || head.channels > 56 {
        return Err(err("bad header"));
    }
    Ok(head)
}

/// The header (size, channels, depth, colour mode), from the first 26 bytes.
pub(crate) fn header(path: &Path) -> Result<Header, MediaError> {
    let mut f = File::open(path)?;
    let h = read_n(&mut f, 26)?;
    parse_header(&h)
}

/// Whether the merged picture carries transparency (a negative layer count), and where the image
/// data starts.
fn sections<R: Read + Seek>(r: &mut R, big: bool) -> Result<bool, MediaError> {
    r.seek(SeekFrom::Start(26))?;
    let color = be32(&read_n(r, 4)?) as i64;
    r.seek(SeekFrom::Current(color))?;
    let resources = be32(&read_n(r, 4)?) as i64;
    r.seek(SeekFrom::Current(resources))?;
    let (len, len_size) = if big {
        let b = read_n(r, 8)?;
        (u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]), 8u64)
    } else {
        (be32(&read_n(r, 4)?) as u64, 4)
    };
    let start = r.stream_position()?;
    let mut transparent = false;
    if len >= len_size + 2 {
        // Layer info: its length, then the layer count (negative: the merged alpha is first).
        r.seek(SeekFrom::Current(len_size as i64))?;
        let count = be16(&read_n(r, 2)?) as i16;
        transparent = count < 0;
    }
    r.seek(SeekFrom::Start(start + len))?;
    Ok(transparent)
}

/// Unpacks one PackBits row into `out` (exactly its length).
fn packbits(src: &[u8], out: &mut [u8]) -> Result<(), MediaError> {
    let (mut i, mut o) = (0, 0);
    while o < out.len() {
        let n = *src.get(i).ok_or_else(|| err("short RLE row"))? as i8;
        i += 1;
        if n >= 0 {
            let len = n as usize + 1;
            let bytes = src.get(i..i + len).ok_or_else(|| err("short RLE row"))?;
            let take = len.min(out.len() - o);
            out[o..o + take].copy_from_slice(&bytes[..take]);
            i += len;
            o += take;
        } else if n != -128 {
            let len = (1 - n as isize) as usize;
            let v = *src.get(i).ok_or_else(|| err("short RLE row"))?;
            i += 1;
            let take = len.min(out.len() - o);
            out[o..o + take].fill(v);
            o += take;
        }
    }
    Ok(())
}

/// The merged picture.
pub(crate) fn decode(path: &Path) -> Result<RgbaImage, MediaError> {
    let mut r = BufReader::new(File::open(path)?);
    let head = parse_header(&read_n(&mut r, 26)?)?;
    let (w, h) = (head.width as usize, head.height as usize);
    crate::decode::check_dimensions(w as u64, h as u64)?;
    if head.depth != 8 && head.depth != 16 {
        return Err(MediaError::Unsupported(format!("{}-bit Photoshop documents", head.depth)));
    }
    let colour = match head.mode {
        1 => 1,
        3 => 3,
        4 => 4,
        m => return Err(MediaError::Unsupported(format!("Photoshop colour mode {m}"))),
    };
    if (head.channels as usize) < colour {
        return Err(err("fewer channels than its colour mode needs"));
    }
    let _one_at_a_time = crate::decode::large_decode_guard(w as u64, h as u64);
    let transparent = sections(&mut r, head.big)?;
    let wanted = (colour + usize::from(transparent && head.channels as usize > colour)).min(head.channels as usize);
    let bps = head.depth as usize / 8;
    let row_bytes = w * bps;
    let compression = be16(&read_n(&mut r, 2)?);
    let channels = head.channels as usize;
    // Planar: every row of channel 0, then of channel 1, ...; only the channels used are kept.
    let mut planes = vec![vec![0u8; w * h]; wanted];
    let mut row = vec![0u8; row_bytes];
    let keep = |plane: &mut Vec<u8>, y: usize, row: &[u8]| {
        let dst = &mut plane[y * w..(y + 1) * w];
        // 16-bit samples: the high byte.
        for (x, d) in dst.iter_mut().enumerate() {
            *d = row[x * bps];
        }
    };
    match compression {
        0 => {
            for plane in planes.iter_mut() {
                for y in 0..h {
                    r.read_exact(&mut row).map_err(|_| err("the image data ends early"))?;
                    keep(plane, y, &row);
                }
            }
        }
        1 => {
            let size = if head.big { 4 } else { 2 };
            let table = read_n(&mut r, channels * h * size)?;
            let lens: Vec<usize> = table.chunks_exact(size).map(|b| if size == 4 { be32(b) as usize } else { be16(b) as usize }).collect();
            for (c, plane) in planes.iter_mut().enumerate() {
                for y in 0..h {
                    let len = lens[c * h + y];
                    if len > row_bytes * 2 + 16 {
                        return Err(err("an RLE row longer than it can be"));
                    }
                    let packed = read_n(&mut r, len)?;
                    packbits(&packed, &mut row)?;
                    keep(plane, y, &row);
                }
            }
        }
        c => return Err(MediaError::Unsupported(format!("Photoshop compression {c}"))),
    }
    let mut out = RgbaImage::new(w as u32, h as u32);
    for (i, px) in out.as_mut().chunks_exact_mut(4).enumerate() {
        let (r, g, b) = match colour {
            1 => (planes[0][i], planes[0][i], planes[0][i]),
            3 => (planes[0][i], planes[1][i], planes[2][i]),
            // CMYK is stored inverted (0 = full ink); a plain conversion without a profile.
            _ => {
                let k = planes[3][i] as u32;
                let f = |v: u8| ((v as u32 * k + 127) / 255) as u8;
                (f(planes[0][i]), f(planes[1][i]), f(planes[2][i]))
            }
        };
        let a = if wanted > colour { planes[colour][i] } else { 255 };
        px.copy_from_slice(&[r, g, b, a]);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PSD: `channels` planes of `w` x `h`, channel c's value at (x, y) = c * 60 + x, written
    /// raw or RLE; `layers` as the layer count (negative: merged transparency).
    pub(crate) fn psd(w: u32, h: u32, mode: u16, channels: u16, rle: bool, layers: i16) -> Vec<u8> {
        let mut b = b"8BPS".to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&[0; 6]);
        b.extend_from_slice(&channels.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&8u16.to_be_bytes());
        b.extend_from_slice(&mode.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes()); // colour mode data
        b.extend_from_slice(&0u32.to_be_bytes()); // image resources
        // Layer and mask info: layer info length 2, the count.
        b.extend_from_slice(&6u32.to_be_bytes());
        b.extend_from_slice(&2u32.to_be_bytes());
        b.extend_from_slice(&layers.to_be_bytes());
        b.extend_from_slice(&(rle as u16).to_be_bytes());
        let row = |c: u16| (0..w).map(|x| (c as u32 * 60 + x) as u8).collect::<Vec<u8>>();
        if rle {
            // Each row as literal runs of up to 128 bytes.
            let pack = |r: &[u8]| r.chunks(128).flat_map(|c| std::iter::once((c.len() - 1) as u8).chain(c.iter().copied())).collect::<Vec<u8>>();
            let rows: Vec<Vec<u8>> = (0..channels).flat_map(|c| (0..h).map(move |_| c)).map(|c| pack(&row(c))).collect();
            for r in &rows {
                b.extend_from_slice(&(r.len() as u16).to_be_bytes());
            }
            for r in &rows {
                b.extend_from_slice(r);
            }
        } else {
            for c in 0..channels {
                for _ in 0..h {
                    b.extend_from_slice(&row(c));
                }
            }
        }
        b
    }

    #[test]
    fn rgb_raw_and_rle_read_the_same() {
        let dir = tempfile::tempdir().unwrap();
        for rle in [false, true] {
            let p = dir.path().join(format!("a{rle}.psd"));
            std::fs::write(&p, psd(5, 3, 3, 3, rle, 1)).unwrap();
            let img = decode(&p).unwrap();
            assert_eq!(img.dimensions(), (5, 3));
            assert_eq!(img.get_pixel(2, 1).0, [2, 62, 122, 255]);
        }
        assert_eq!(header(&dir.path().join("afalse.psd")).unwrap().width, 5);
    }

    #[test]
    fn transparency_only_when_the_file_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.psd");
        std::fs::write(&p, psd(4, 2, 3, 4, true, -1)).unwrap();
        assert_eq!(decode(&p).unwrap().get_pixel(1, 0).0, [1, 61, 121, 181]);
        // Four channels, positive layer count: the fourth is a saved selection, not alpha.
        std::fs::write(&p, psd(4, 2, 3, 4, true, 2)).unwrap();
        assert_eq!(decode(&p).unwrap().get_pixel(1, 0).0[3], 255);
    }

    #[test]
    fn grayscale_cmyk_and_refusals() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("g.psd");
        std::fs::write(&p, psd(3, 1, 1, 1, false, 0)).unwrap();
        assert_eq!(decode(&p).unwrap().get_pixel(2, 0).0, [2, 2, 2, 255]);
        std::fs::write(&p, psd(3, 1, 4, 4, false, 0)).unwrap();
        // C = x, M = 60 + x, Y = 120 + x, K = 180 + x (inverted ink), scaled by K.
        assert_eq!(decode(&p).unwrap().get_pixel(0, 0).0, [0, 42, 85, 255]);
        std::fs::write(&p, psd(3, 1, 2, 1, false, 0)).unwrap();
        assert!(matches!(decode(&p), Err(MediaError::Unsupported(_))));
        let mut short = psd(3, 2, 3, 3, true, 0);
        short.truncate(short.len() - 4);
        std::fs::write(&p, short).unwrap();
        assert!(matches!(decode(&p), Err(MediaError::Decode(_))));
        std::fs::write(&p, b"8BPS").unwrap();
        assert!(decode(&p).is_err());
    }

    #[test]
    fn packbits_runs() {
        let mut out = [0u8; 6];
        packbits(&[0xfe, 7, 1, 1, 2], &mut out[..5]).unwrap();
        assert_eq!(&out[..5], &[7, 7, 7, 1, 2]);
        assert!(packbits(&[5, 1], &mut out).is_err());
    }
}
