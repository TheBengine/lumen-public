//! Where an MP4's picture starts, as its edit lists say.
//!
//! A cut that copies the compressed video has to begin at a key frame, but the file can say that
//! playing begins later: each track's edit list (`moov/trak/edts/elst`) names the time in the
//! track where its presentation starts. Browsers (and so Lumen's player), FFmpeg-based players and
//! Apple's follow it; Windows' own reader does not, and plays from the key frame.
//!
//! [`set_start`] writes that start into a file Lumen has just saved, and [`start_of`] reads it
//! from a file to edit, so that the editor's time 0 is the frame the preview shows at 0.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const HNS_PER_SECOND: i128 = 10_000_000;
/// A `moov` larger than this is left alone (hours of video have a few MB).
const MAX_MOOV: u64 = 256 << 20;
/// What may follow the `moov` and is moved along with it.
const MAX_TAIL: u64 = 16 << 20;

/// One box: its type, where its body starts and ends in the slice.
struct BoxAt {
    kind: [u8; 4],
    start: usize,
    body: usize,
    end: usize,
}

/// The boxes in `data`, one after the other. `None` when a size does not fit.
fn boxes(data: &[u8]) -> Option<Vec<BoxAt>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = u32::from_be_bytes(data[at..at + 4].try_into().ok()?) as u64;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().ok()?;
        let (header, size) = match size {
            0 => (8, (data.len() - at) as u64),
            1 => (16, u64::from_be_bytes(data.get(at + 8..at + 16)?.try_into().ok()?)),
            n => (8, n),
        };
        let end = at.checked_add(usize::try_from(size).ok()?)?;
        if size < header as u64 || end > data.len() {
            return None;
        }
        out.push(BoxAt { kind, start: at, body: at + header, end });
        at = end;
    }
    Some(out)
}

fn find<'a>(list: &'a [BoxAt], kind: &[u8; 4]) -> Option<&'a BoxAt> {
    list.iter().find(|b| &b.kind == kind)
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Option<Vec<u8>> {
    let size = u32::try_from(body.len().checked_add(8)?).ok()?;
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    Some(out)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// `(time scale, duration)` of an `mvhd` or `mdhd` body.
fn scale_and_duration(body: &[u8]) -> Option<(u32, u64)> {
    match *body.first()? {
        0 => Some((u32_at(body, 12)?, u32_at(body, 16)? as u64)),
        1 => Some((u32_at(body, 20)?, u64_at(body, 24)?)),
        _ => None,
    }
}

/// The body with its duration replaced: `at` is where a version 0 header keeps it (4 bytes), and
/// a version 1 header keeps it 8 bytes later (8 bytes).
fn with_duration(body: &[u8], at: usize, duration: u64) -> Option<Vec<u8>> {
    let mut out = body.to_vec();
    match *body.first()? {
        0 => out.get_mut(at..at + 4)?.copy_from_slice(&u32::try_from(duration).ok()?.to_be_bytes()),
        1 => out.get_mut(at + 8..at + 16)?.copy_from_slice(&duration.to_be_bytes()),
        _ => return None,
    }
    Some(out)
}

/// `hns` (100 ns units) in a time scale, rounded to the nearest unit.
fn to_scale(hns: i64, scale: u32) -> i128 {
    (hns as i128 * scale as i128 + HNS_PER_SECOND / 2).div_euclid(HNS_PER_SECOND)
}

/// The `(time scale, duration)` of a `trak` body's media, and its handler (`vide`, `soun`).
fn media_of(trak: &[u8], inner: &[BoxAt]) -> Option<(u32, u64, [u8; 4])> {
    let mdia = find(inner, b"mdia")?;
    let mdia_body = &trak[mdia.body..mdia.end];
    let parts = boxes(mdia_body)?;
    let mdhd = find(&parts, b"mdhd")?;
    let (scale, duration) = scale_and_duration(&mdia_body[mdhd.body..mdhd.end])?;
    let handler = find(&parts, b"hdlr").and_then(|h| mdia_body.get(h.body + 8..h.body + 12)).and_then(|h| h.try_into().ok()).unwrap_or([0; 4]);
    (scale > 0).then_some((scale, duration, handler))
}

/// A `moov` body in which every track is presented from `start` (100 ns into its media) for
/// `length`. `None` when the `moov` is not
/// laid out as expected: nothing should be changed then.
fn with_start(moov: &[u8], start: i64, length: i64) -> Option<Vec<u8>> {
    let top = boxes(moov)?;
    let mvhd = find(&top, b"mvhd")?;
    let (movie_scale, _) = scale_and_duration(&moov[mvhd.body..mvhd.end])?;
    if movie_scale == 0 || start < 0 || length <= 0 {
        return None;
    }
    let mut traks: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut longest = 0u64;
    for (i, b) in top.iter().enumerate().filter(|(_, b)| &b.kind == b"trak") {
        let trak = &moov[b.body..b.end];
        let inner = boxes(trak)?;
        let (scale, _, _) = media_of(trak, &inner)?;
        find(&inner, b"tkhd")?;
        let media_time = to_scale(start, scale);
        // Every track is given the same length. A track's own duration can't shorten it: that
        // counts decode times, and the last frames are shown later than they are decoded.
        let shown = u64::try_from(to_scale(length, movie_scale)).ok()?;
        longest = longest.max(shown);
        let mut elst = Vec::new();
        match (u32::try_from(shown), i32::try_from(media_time)) {
            (Ok(shown), Ok(media_time)) => {
                elst.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
                elst.extend_from_slice(&shown.to_be_bytes());
                elst.extend_from_slice(&media_time.to_be_bytes());
            }
            _ => {
                elst.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 1]);
                elst.extend_from_slice(&shown.to_be_bytes());
                elst.extend_from_slice(&i64::try_from(media_time).ok()?.to_be_bytes());
            }
        }
        elst.extend_from_slice(&[0, 1, 0, 0]); // plays at normal speed
        let edts = boxed(b"edts", &boxed(b"elst", &elst)?)?;
        let mut out = Vec::with_capacity(trak.len() + edts.len());
        for part in &inner {
            match &part.kind {
                b"edts" => {}
                b"tkhd" => {
                    out.extend_from_slice(&boxed(b"tkhd", &with_duration(&trak[part.body..part.end], 20, shown)?)?);
                    out.extend_from_slice(&edts);
                }
                _ => out.extend_from_slice(&trak[part.start..part.end]),
            }
        }
        traks.push((i, boxed(b"trak", &out)?));
    }
    if traks.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(moov.len() + traks.len() * 64);
    for (i, b) in top.iter().enumerate() {
        match &b.kind {
            b"mvhd" => out.extend_from_slice(&boxed(b"mvhd", &with_duration(&moov[b.body..b.end], 16, longest)?)?),
            b"trak" => out.extend_from_slice(&traks.iter().find(|(n, _)| *n == i)?.1),
            _ => out.extend_from_slice(&moov[b.start..b.end]),
        }
    }
    Some(out)
}

/// Where the first video track's presentation starts in its media (100 ns), when its edit list is
/// one plain edit. `None` without an edit list, or with one that does more than set the start.
fn start_in(moov: &[u8]) -> Option<i64> {
    let top = boxes(moov)?;
    for b in top.iter().filter(|b| &b.kind == b"trak") {
        let trak = &moov[b.body..b.end];
        let inner = boxes(trak)?;
        let Some((scale, _, handler)) = media_of(trak, &inner) else { continue };
        if &handler != b"vide" {
            continue;
        }
        let edts = find(&inner, b"edts")?;
        let edts_body = &trak[edts.body..edts.end];
        let parts = boxes(edts_body)?;
        let elst = find(&parts, b"elst")?;
        let body = &edts_body[elst.body..elst.end];
        if u32_at(body, 4)? != 1 {
            return None;
        }
        let (media_time, rate) = match *body.first()? {
            0 => (u32_at(body, 12)? as i32 as i64, u32_at(body, 16)?),
            1 => (u64_at(body, 16)? as i64, u32_at(body, 24)?),
            _ => return None,
        };
        if media_time < 0 || rate != 0x0001_0000 {
            return None;
        }
        return i64::try_from(media_time as i128 * HNS_PER_SECOND / scale as i128).ok();
    }
    None
}

/// The file's top-level boxes: `(type, offset, size)`. Reads only their headers.
fn top_level(file: &mut File) -> io::Result<Vec<([u8; 4], u64, u64)>> {
    let len = file.metadata()?.len();
    let mut out = Vec::new();
    let mut at = 0u64;
    while at + 8 <= len {
        let mut head = [0u8; 16];
        file.seek(SeekFrom::Start(at))?;
        let got = if at + 16 <= len { 16 } else { 8 };
        file.read_exact(&mut head[..got])?;
        let kind: [u8; 4] = [head[4], head[5], head[6], head[7]];
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            0 => len - at,
            1 if got == 16 => u64::from_be_bytes(head[8..16].try_into().unwrap_or([0; 8])),
            1 => return Ok(Vec::new()),
            n => n as u64,
        };
        if size < 8 || at + size > len {
            return Ok(Vec::new()); // not an MP4, or a damaged one
        }
        out.push((kind, at, size));
        at += size;
    }
    Ok(out)
}

/// The `moov` body of an MP4 (and where the box lies), when it has an `ftyp` and a `moov` of a
/// usable size.
fn read_moov(file: &mut File) -> io::Result<Option<(Vec<u8>, u64, u64)>> {
    let top = top_level(file)?;
    if !top.iter().any(|(k, _, _)| k == b"ftyp") {
        return Ok(None);
    }
    let Some(&(_, at, size)) = top.iter().find(|(k, _, _)| k == b"moov") else { return Ok(None) };
    if size > MAX_MOOV {
        return Ok(None);
    }
    // A 64-bit size takes 16 bytes of header; `moov` never needs one below the limit above, and
    // a file that uses one anyway is left alone.
    let mut head = [0u8; 4];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut head)?;
    if u32::from_be_bytes(head) as u64 != size {
        return Ok(None);
    }
    let mut body = vec![0u8; (size - 8) as usize];
    file.seek(SeekFrom::Start(at + 8))?;
    file.read_exact(&mut body)?;
    Ok(Some((body, at, size)))
}

/// Where the video in the MP4 at `path` starts to be shown, in 100 ns of its media's time (which
/// is the time Windows' reader gives its samples). `None` when the file says nothing about it.
pub(crate) fn start_of(path: &Path) -> Option<i64> {
    let mut file = File::open(path).ok()?;
    let (moov, _, _) = read_moov(&mut file).ok()??;
    start_in(&moov)
}

/// Makes the MP4 at `path` start `start` (100 ns) into its tracks and last `length`: an edit list
/// in every track. `Ok(false)` when the file is not laid out the way Lumen's own saves are (its
/// `moov` after the samples), and nothing was changed. An error may leave the file unusable.
pub(crate) fn set_start(path: &Path, start: i64, length: i64) -> io::Result<bool> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    let Some((moov, at, size)) = read_moov(&mut file)? else { return Ok(false) };
    // Samples after the `moov` would move, and their offsets with them.
    if top_level(&mut file)?.iter().any(|&(k, offset, _)| &k == b"mdat" && offset > at) || len - (at + size) > MAX_TAIL {
        return Ok(false);
    }
    let Some(changed) = with_start(&moov, start, length).and_then(|body| boxed(b"moov", &body)) else { return Ok(false) };
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(at + size))?;
    file.read_to_end(&mut tail)?;
    file.seek(SeekFrom::Start(at))?;
    file.write_all(&changed)?;
    file.write_all(&tail)?;
    file.set_len(at + changed.len() as u64 + tail.len() as u64)?;
    file.sync_all()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        boxed(kind, body).unwrap()
    }

    /// A version 0 `mvhd`/`mdhd`-shaped body: time scale and duration at 12 and 16.
    fn header(scale: u32, duration: u32, len: usize) -> Vec<u8> {
        let mut b = vec![0u8; len];
        b[12..16].copy_from_slice(&scale.to_be_bytes());
        b[16..20].copy_from_slice(&duration.to_be_bytes());
        b
    }

    fn trak(handler: &[u8; 4], scale: u32, duration: u32, edts: Option<Vec<u8>>) -> Vec<u8> {
        let mut hdlr = vec![0u8; 24];
        hdlr[8..12].copy_from_slice(handler);
        let mdia = [bx(b"mdhd", &header(scale, duration, 24)), bx(b"hdlr", &hdlr), bx(b"minf", b"samples")].concat();
        let mut body = bx(b"tkhd", &vec![0u8; 84]);
        if let Some(e) = edts {
            body.extend_from_slice(&e);
        }
        body.extend_from_slice(&bx(b"mdia", &mdia));
        bx(b"trak", &body)
    }

    fn moov(traks: &[Vec<u8>]) -> Vec<u8> {
        let mut body = bx(b"mvhd", &header(1000, 40_000, 100));
        for t in traks {
            body.extend_from_slice(t);
        }
        body.extend_from_slice(&bx(b"udta", b"kept"));
        body
    }

    #[test]
    fn a_start_is_written_into_every_track_and_read_back() {
        let before = moov(&[trak(b"vide", 30_000, 1_200_000, None), trak(b"soun", 44_100, 1_764_000, None)]);
        assert_eq!(start_in(&before), None);
        // Half a second in, for ten seconds.
        let after = with_start(&before, 5_000_000, 100_000_000).unwrap();
        assert_eq!(start_in(&after), Some(5_000_000));
        let top = boxes(&after).unwrap();
        assert_eq!(top.iter().map(|b| &b.kind).collect::<Vec<_>>(), [b"mvhd", b"trak", b"trak", b"udta"]);
        assert_eq!(scale_and_duration(&after[top[0].body..top[0].end]), Some((1000, 10_000)));
        for (b, media_time) in top[1..3].iter().zip([15_000u32, 22_050]) {
            let trak = &after[b.body..b.end];
            let inner = boxes(trak).unwrap();
            assert_eq!(inner.iter().map(|b| &b.kind).collect::<Vec<_>>(), [b"tkhd", b"edts", b"mdia"]);
            assert_eq!(u32_at(&trak[inner[0].body..inner[0].end], 20), Some(10_000));
            let elst = &trak[inner[1].body + 8..inner[1].end];
            assert_eq!(elst, [&[0, 0, 0, 0, 0, 0, 0, 1][..], &10_000u32.to_be_bytes(), &media_time.to_be_bytes(), &[0, 1, 0, 0]].concat());
        }
        // Written again, the old edit list is replaced, not kept beside the new one.
        let again = with_start(&after, 10_000_000, 50_000_000).unwrap();
        assert_eq!(start_in(&again), Some(10_000_000));
        assert_eq!(again.len(), after.len());
    }

    #[test]
    fn only_a_single_plain_edit_of_the_video_sets_the_start() {
        let elst = |entries: &[(u32, i32)]| {
            let mut b = vec![0, 0, 0, 0];
            b.extend_from_slice(&(entries.len() as u32).to_be_bytes());
            for (shown, media_time) in entries {
                b.extend_from_slice(&shown.to_be_bytes());
                b.extend_from_slice(&media_time.to_be_bytes());
                b.extend_from_slice(&[0, 1, 0, 0]);
            }
            Some(bx(b"edts", &bx(b"elst", &b)))
        };
        let video = |e| moov(&[trak(b"soun", 44_100, 1, elst(&[(1, 44_100)])), trak(b"vide", 30_000, 1, e)]);
        assert_eq!(start_in(&video(elst(&[(10_000, 17_000)]))), Some(5_666_666));
        // An empty edit first (a delayed start), or two pieces: not just a start.
        assert_eq!(start_in(&video(elst(&[(500, -1), (10_000, 17_000)]))), None);
        assert_eq!(start_in(&video(elst(&[(5_000, 0), (5_000, 300_000)]))), None);
        assert_eq!(start_in(&video(None)), None);
    }

    #[test]
    fn a_broken_moov_is_left_alone() {
        assert!(with_start(b"\0\0\0\x40mvhd", 1, 1).is_none());
        assert!(with_start(&moov(&[]), 1, 1).is_none());
        assert!(start_in(b"\0\0\0\x02xx").is_none());
    }
}
