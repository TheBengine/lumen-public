//! Trimming an MP3 without re-encoding: whole MPEG frames are copied, the ID3 tags (with the
//! cover) stay byte for byte, and the Xing/LAME header is rewritten. With a LAME header the cut is
//! sample-exact for gapless decoders (its encoder delay and padding are set to the kept part;
//! two extra frames in front refill the bit reservoir); without one it falls on frame boundaries
//! (about 26 ms).
//!
//! AAC in M4A and Opus in Ogg are cut by FFmpeg (when it is installed) with `-c copy`, at packet
//! boundaries (about 21 ms); tags and pictures are written afterwards as for any saved sound.

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{AudioEdit, AudioFormat, AudioOutput};
use crate::error::MediaError;
use crate::transcode::TranscodeError;

/// The MP3 decoder's own delay, which LAME's delay and padding fields leave out.
const DECODER_DELAY: u64 = 529;
/// Frames copied in front of the first wanted one, so its bit reservoir and overlap are right.
const LEAD_FRAMES: u64 = 2;
const LAME_EXT_LEN: usize = 36;

/// A plain trim of an MP3 saved as MP3 with the default output is cut without re-encoding.
pub fn applies(source: &Path, edit: &AudioEdit, format: AudioFormat, output: &AudioOutput) -> bool {
    let mp3 = source.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
    mp3 && format == AudioFormat::Mp3 && *output == AudioOutput::default() && edit.is_trim_only() && !edit.is_unchanged()
}

/// The FFmpeg muxer for a plain trim of `source` (codec `codec`) kept as `format` without
/// re-encoding; `None` when the sound has to be re-encoded.
pub fn ffmpeg_muxer(source: &Path, codec: &str, edit: &AudioEdit, format: AudioFormat, output: &AudioOutput) -> Option<&'static str> {
    if *output != AudioOutput::default() || !edit.is_trim_only() || edit.is_unchanged() {
        return None;
    }
    let ext = source.extension()?.to_str()?.to_ascii_lowercase();
    match format {
        AudioFormat::Aac if codec == "aac" && matches!(ext.as_str(), "m4a" | "m4b" | "mp4") => Some("ipod"),
        AudioFormat::Opus if codec == "opus" && matches!(ext.as_str(), "opus" | "ogg" | "oga") => Some("opus"),
        _ => None,
    }
}

/// The FFmpeg arguments that copy `[start, end)` seconds of the first sound track of `source`.
/// The start is an output option: packets before it are dropped by their time (seeking the input
/// lands wherever the file's index allows, and the extra lead-in would be kept).
pub(crate) fn ffmpeg_trim_args(source: &Path, target: &Path, start: f64, end: Option<f64>, muxer: &str) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec!["-i".into(), source.as_os_str().to_owned()];
    if start > 0.0 {
        a.extend(["-ss".into(), format!("{start:.6}").into()]);
    }
    if let Some(e) = end {
        a.extend(["-t".into(), format!("{:.6}", (e - start).max(0.0)).into()]);
    }
    a.extend(["-map", "0:a:0", "-c", "copy", "-map_metadata", "-1", "-f", muxer].map(OsString::from));
    a.push(target.as_os_str().to_owned());
    a
}

/// Cuts with FFmpeg's stream copy; `duration` is the kept length (for progress).
#[allow(clippy::too_many_arguments)]
pub fn trim_ffmpeg(
    source: &Path,
    target: &Path,
    start: f64,
    end: Option<f64>,
    muxer: &str,
    duration: Option<f64>,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<(), TranscodeError> {
    crate::ffmpeg::run_ffmpeg(&ffmpeg_trim_args(source, target, start, end, muxer), duration, cancel, progress)
}

fn bad(what: &str) -> MediaError {
    MediaError::Unsupported(format!("mp3 cut: {what}"))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Header {
    mpeg1: bool,
    rate: u32,
    len: usize,
    mono: bool,
}

impl Header {
    fn parse(b: &[u8]) -> Option<Header> {
        if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
            return None;
        }
        let version = (b[1] >> 3) & 3; // 0: 2.5, 2: 2, 3: 1
        let layer = (b[1] >> 1) & 3; // 1: Layer III
        if version == 1 || layer != 1 {
            return None;
        }
        let bitrate_index = (b[2] >> 4) as usize;
        let rate_index = ((b[2] >> 2) & 3) as usize;
        if bitrate_index == 0 || bitrate_index == 15 || rate_index == 3 {
            return None;
        }
        const BR1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
        const BR2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        let mpeg1 = version == 3;
        let rate = [[11_025, 12_000, 8_000], [0, 0, 0], [22_050, 24_000, 16_000], [44_100, 48_000, 32_000]][version as usize][rate_index];
        let kbps = if mpeg1 { BR1[bitrate_index] } else { BR2[bitrate_index] };
        let padding = ((b[2] >> 1) & 1) as usize;
        let len = (if mpeg1 { 144_000 } else { 72_000 } * kbps / rate) as usize + padding;
        Some(Header { mpeg1, rate, len, mono: b[3] >> 6 == 3 })
    }

    fn samples(&self) -> u64 {
        if self.mpeg1 {
            1152
        } else {
            576
        }
    }

    fn side_info(&self) -> usize {
        match (self.mpeg1, self.mono) {
            (true, false) => 32,
            (true, true) | (false, false) => 17,
            (false, true) => 9,
        }
    }

    fn same_stream(&self, other: &Header) -> bool {
        self.mpeg1 == other.mpeg1 && self.rate == other.rate
    }
}

/// CRC-16/ARC (as LAME computes its tag and music checksums).
fn crc16(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
        }
    }
    crc
}

/// The parts of an MP3 file.
struct Mp3<'a> {
    id3v2: &'a [u8],
    /// The Xing/Info frame and where its LAME extension starts (if any).
    info: Option<(&'a [u8], Option<usize>)>,
    frames: Vec<(usize, usize)>,
    trailer: &'a [u8],
    header: Header,
}

fn id3v2_len(b: &[u8]) -> usize {
    if b.len() < 10 || &b[..3] != b"ID3" {
        return 0;
    }
    let size = b[6..10].iter().fold(0usize, |a, &x| (a << 7) | (x & 0x7F) as usize);
    (10 + size + if b[5] & 0x10 != 0 { 10 } else { 0 }).min(b.len())
}

fn parse(bytes: &[u8]) -> Result<Mp3<'_>, MediaError> {
    let start = id3v2_len(bytes);
    let mut end = bytes.len();
    if end >= start + 128 && &bytes[end - 128..end - 125] == b"TAG" {
        end -= 128;
    }
    let mut frames = Vec::new();
    let mut at = start;
    let mut first: Option<Header> = None;
    while at + 4 <= end {
        match Header::parse(&bytes[at..]) {
            Some(h) if at + h.len <= end && first.is_none_or(|f| f.same_stream(&h)) => {
                // The first frame counts only if the next one follows it (no false sync).
                if first.is_none() && at + h.len + 4 <= end && Header::parse(&bytes[at + h.len..]).is_none() {
                    at += 1;
                    continue;
                }
                first.get_or_insert(h);
                frames.push((at, h.len));
                at += h.len;
            }
            _ => {
                if first.is_some() && frames.last().is_some_and(|&(o, l)| o + l == at) && end - at < 4096 {
                    // Junk or an APE tag after the last frame: kept as it is.
                    break;
                }
                at += 1;
            }
        }
    }
    let header = first.ok_or_else(|| bad("no MPEG audio frames"))?;
    let audio_end = frames.last().map_or(start, |&(o, l)| o + l);
    let trailer = &bytes[audio_end..];
    // A Xing/Info (or VBRI) first frame holds no sound.
    let mut info = None;
    if let Some(&(o, l)) = frames.first() {
        let f = &bytes[o..o + l];
        let tag_at = 4 + header.side_info();
        let id = f.get(tag_at..tag_at + 4);
        if id == Some(b"Xing") || id == Some(b"Info") {
            let flags = u32::from_be_bytes(f[tag_at + 4..tag_at + 8].try_into().map_err(|_| bad("short Xing tag"))?);
            let mut ext = tag_at + 8;
            for (bit, size) in [(1, 4), (2, 4), (4, 100), (8, 4)] {
                if flags & bit != 0 {
                    ext += size;
                }
            }
            let lame = f.get(ext..ext + 4).filter(|e| *e == b"LAME" || *e == b"Lavf" || *e == b"Lavc").map(|_| ext);
            let lame = lame.filter(|&e| e + LAME_EXT_LEN <= f.len());
            info = Some((f, lame));
            frames.remove(0);
        } else if f.get(36..40) == Some(b"VBRI") {
            frames.remove(0);
        }
    }
    if frames.is_empty() {
        return Err(bad("no MPEG audio frames"));
    }
    Ok(Mp3 { id3v2: &bytes[..start], info, frames, trailer, header })
}

/// The new Xing/Info frame: frame and byte counts, seek table, delay/padding, checksums.
fn info_frame(old: &[u8], lame: usize, header: &Header, frames: &[&[u8]], delay: u64, padding: u64) -> Vec<u8> {
    let mut f = old.to_vec();
    let tag_at = 4 + header.side_info();
    // Always write frames, bytes and the seek table where the old tag had room for them.
    let flags = u32::from_be_bytes([f[tag_at + 4], f[tag_at + 5], f[tag_at + 6], f[tag_at + 7]]);
    let audio_bytes: usize = frames.iter().map(|x| x.len()).sum();
    let total = (f.len() + audio_bytes) as u64;
    let mut at = tag_at + 8;
    if flags & 1 != 0 {
        f[at..at + 4].copy_from_slice(&(frames.len() as u32).to_be_bytes());
        at += 4;
    }
    if flags & 2 != 0 {
        f[at..at + 4].copy_from_slice(&(total as u32).to_be_bytes());
        at += 4;
    }
    if flags & 4 != 0 {
        let mut offsets = Vec::with_capacity(frames.len());
        let mut pos = f.len() as u64;
        for x in frames {
            offsets.push(pos);
            pos += x.len() as u64;
        }
        for i in 0..100 {
            let fi = (i * frames.len() / 100).min(frames.len() - 1);
            f[at + i] = ((offsets[fi] * 256 / total.max(1)).min(255)) as u8;
        }
    }
    // LAME extension: delay/padding at +21, music length at +28, music CRC at +32, tag CRC at +34.
    let d = delay.min(4095) as u32;
    let p = padding.min(4095) as u32;
    let trim = (d << 12) | p;
    f[lame + 21..lame + 24].copy_from_slice(&trim.to_be_bytes()[1..]);
    f[lame + 28..lame + 32].copy_from_slice(&(total as u32).to_be_bytes());
    let music = frames.iter().fold(0u16, |c, x| crc16(x, c));
    f[lame + 32..lame + 34].copy_from_slice(&music.to_be_bytes());
    let tag = crc16(&f[..lame + 34], 0);
    f[lame + 34..lame + 36].copy_from_slice(&tag.to_be_bytes());
    f
}

/// Writes `[start, end)` seconds of the MP3 `source` to `target` without re-encoding.
pub fn trim_mp3(source: &Path, target: &Path, start: f64, end: Option<f64>, cancel: &AtomicBool) -> Result<(), TranscodeError> {
    let fail = TranscodeError::Failed;
    let bytes = std::fs::read(source).map_err(|e| fail(e.into()))?;
    let mp3 = parse(&bytes).map_err(fail)?;
    let spf = mp3.header.samples();
    let n = mp3.frames.len() as u64;
    let rate = mp3.header.rate as f64;
    // Delay and padding the file states (as a gapless decoder applies them).
    let lame = mp3.info.and_then(|(f, l)| l.map(|l| (f, l)));
    let (src_delay, src_padding) = match lame {
        Some((f, l)) => {
            let t = u32::from_be_bytes([0, f[l + 21], f[l + 22], f[l + 23]]);
            ((t >> 12) as u64 + DECODER_DELAY, ((t & 0xFFF) as u64).saturating_sub(DECODER_DELAY))
        }
        None => (0, 0),
    };
    let decoded = (n * spf).saturating_sub(src_delay + src_padding);
    let s = ((start.max(0.0) * rate).round() as u64).min(decoded);
    let e = end.map_or(decoded, |e| ((e * rate).round() as u64).min(decoded));
    if e <= s {
        return Err(fail(bad("the kept part is empty")));
    }
    let (k0, k1, delay, padding) = if lame.is_some() {
        let k0 = ((s + src_delay) / spf).saturating_sub(LEAD_FRAMES);
        let k1 = (e + src_delay).div_ceil(spf).min(n);
        let delay = s + src_delay - k0 * spf;
        let padding = (k1 - k0) * spf - delay - (e - s);
        (k0, k1, delay, padding)
    } else {
        (s / spf, e.div_ceil(spf).min(n), 0, 0)
    };
    let fits = delay >= DECODER_DELAY && delay - DECODER_DELAY <= 4095 && padding + DECODER_DELAY <= 4095;
    if lame.is_some() && !fits {
        return Err(fail(bad("the cut does not fit the LAME header")));
    }
    let kept: Vec<&[u8]> = mp3.frames[k0 as usize..k1 as usize].iter().map(|&(o, l)| &bytes[o..o + l]).collect();
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(mp3.id3v2);
    // A Xing tag without LAME data would state the old length: it is left out.
    if let (Some((f, _)), Some((_, l))) = (mp3.info, lame) {
        out.extend(info_frame(f, l, &mp3.header, &kept, delay - DECODER_DELAY, padding + DECODER_DELAY));
    }
    for (i, f) in kept.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return Err(TranscodeError::Cancelled);
        }
        out.extend_from_slice(f);
    }
    out.extend_from_slice(mp3.trailer);
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(target)?;
        file.write_all(&out)?;
        file.sync_all()
    };
    write().map_err(|e| fail(e.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::decode;

    #[test]
    fn ffmpeg_copies_only_plain_trims_of_aac_and_opus() {
        let trim = AudioEdit { start: 1.0, end: Some(3.0), ..Default::default() };
        let none = AudioOutput::default();
        let m4a = Path::new("a.M4A");
        assert_eq!(ffmpeg_muxer(m4a, "aac", &trim, AudioFormat::Aac, &none), Some("ipod"));
        assert_eq!(ffmpeg_muxer(Path::new("a.ogg"), "opus", &trim, AudioFormat::Opus, &none), Some("opus"));
        // Vorbis saved as Opus, ALAC in M4A, a gain, an output choice or nothing to cut: re-encoded.
        assert_eq!(ffmpeg_muxer(Path::new("a.ogg"), "vorbis", &trim, AudioFormat::Opus, &none), None);
        assert_eq!(ffmpeg_muxer(m4a, "alac", &trim, AudioFormat::Aac, &none), None);
        assert_eq!(ffmpeg_muxer(m4a, "aac", &AudioEdit { gain_db: 1.0, ..trim.clone() }, AudioFormat::Aac, &none), None);
        assert_eq!(ffmpeg_muxer(m4a, "aac", &trim, AudioFormat::Aac, &AudioOutput { bitrate_kbps: Some(128), ..none }), None);
        assert_eq!(ffmpeg_muxer(m4a, "aac", &AudioEdit::default(), AudioFormat::Aac, &none), None);
        assert_eq!(ffmpeg_muxer(m4a, "aac", &trim, AudioFormat::Mp3, &none), None);
    }

    #[test]
    fn ffmpeg_trim_arguments() {
        let a: Vec<String> = ffmpeg_trim_args(Path::new("in.m4a"), Path::new("out.m4a"), 1.5, Some(4.0), "ipod")
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(a, ["-i", "in.m4a", "-ss", "1.500000", "-t", "2.500000", "-map", "0:a:0", "-c", "copy", "-map_metadata", "-1", "-f", "ipod", "out.m4a"]);
        let b = ffmpeg_trim_args(Path::new("in.opus"), Path::new("o.opus"), 0.0, None, "opus");
        assert_eq!(b[0], "-i");
    }

    #[test]
    fn ffmpeg_cuts_opus_without_re_encoding() {
        if crate::ffmpeg::tools().is_none() {
            eprintln!("lumen: ffmpeg is not installed; the stream copy cut is not tried");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("a.wav");
        crate::audio::tests::sine_wav(&wav, 48_000, 2, crate::audio::encode::WavSamples::Int16, 4.0);
        let src = dir.path().join("a.opus");
        crate::audio::export(&wav, &src, &AudioEdit { gain_db: -1.0, ..Default::default() }, AudioFormat::Opus, &AtomicBool::new(false), &|_| {}).unwrap();
        let out = dir.path().join("b.opus");
        let muxer = ffmpeg_muxer(&src, "opus", &AudioEdit { start: 1.0, end: Some(3.0), ..Default::default() }, AudioFormat::Opus, &AudioOutput::default());
        trim_ffmpeg(&src, &out, 1.0, Some(3.0), muxer.unwrap(), Some(2.0), &AtomicBool::new(false), &|_| {}).unwrap();
        let (info, s) = decode::read_all(&out).unwrap();
        assert_eq!(info.codec, "opus");
        let secs = s.len() as f64 / 2.0 / info.sample_rate as f64;
        assert!((secs - 2.0).abs() < 0.05, "{secs}");
    }

    /// An MP3 made by Windows' encoder, with a LAME Info frame put in front (as LAME writes it:
    /// delay 576, padding to the frame end).
    fn mp3_with_lame(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let wav = dir.join("a.wav");
        crate::audio::tests::sine_wav(&wav, 44_100, 2, crate::audio::encode::WavSamples::Int16, 3.0);
        let plain = dir.join("plain.mp3");
        crate::audio::export(&wav, &plain, &AudioEdit { gain_db: -1.0, ..Default::default() }, AudioFormat::Mp3, &AtomicBool::new(false), &|_| {}).unwrap();
        let bytes = std::fs::read(&plain).unwrap();
        let mp3 = parse(&bytes).unwrap();
        // Build an Info frame from the first audio frame's header (a silent frame).
        let (o, l) = mp3.frames[0];
        let mut f = vec![0u8; l];
        f[..4].copy_from_slice(&bytes[o..o + 4]);
        let tag_at = 4 + mp3.header.side_info();
        f[tag_at..tag_at + 4].copy_from_slice(b"Info");
        f[tag_at + 4..tag_at + 8].copy_from_slice(&7u32.to_be_bytes());
        let lame = tag_at + 8 + 4 + 4 + 100;
        f[lame..lame + 9].copy_from_slice(b"LAME3.100");
        let frames: Vec<&[u8]> = mp3.frames.iter().map(|&(o, l)| &bytes[o..o + l]).collect();
        let info = info_frame(&f, lame, &mp3.header, &frames, 576, 576);
        let tagged = dir.join("lame.mp3");
        let mut out = mp3.id3v2.to_vec();
        out.extend(info);
        frames.iter().for_each(|x| out.extend_from_slice(x));
        std::fs::write(&tagged, out).unwrap();
        (plain, tagged)
    }

    #[test]
    fn headers_and_crc() {
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, no padding: 417 bytes.
        let h = Header::parse(&[0xFF, 0xFB, 0x90, 0x00]).unwrap();
        assert_eq!((h.mpeg1, h.rate, h.len, h.samples(), h.side_info()), (true, 44_100, 417, 1152, 32));
        assert!(Header::parse(&[0xFF, 0xFD, 0x90, 0x00]).is_none(), "layer II");
        assert_eq!(crc16(b"123456789", 0), 0xBB3D);
    }

    #[test]
    fn lame_cut_is_sample_exact() {
        let dir = tempfile::tempdir().unwrap();
        let (_, src) = mp3_with_lame(dir.path());
        let (info, all) = decode::read_all(&src).unwrap();
        let out = dir.path().join("cut.mp3");
        trim_mp3(&src, &out, 1.0, Some(2.0), &AtomicBool::new(false)).unwrap();
        let (cut_info, cut) = decode::read_all(&out).unwrap();
        assert_eq!(cut_info.sample_rate, info.sample_rate);
        assert_eq!(cut.len(), 44_100 * 2, "decoded {} frames", cut.len() / 2);
        let from = 44_100 * 2;
        let diff = cut.iter().zip(&all[from..from + cut.len()]).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(diff < 1e-4, "{diff}");
        assert!(std::fs::metadata(&out).unwrap().len() < std::fs::metadata(&src).unwrap().len() / 2);
    }

    #[test]
    fn plain_cut_falls_on_frames_and_keeps_tags() {
        let dir = tempfile::tempdir().unwrap();
        let (plain, _) = mp3_with_lame(dir.path());
        // Tags in front: an ID3v2 tag written by lofty.
        let mut tag = lofty::tag::Tag::new(lofty::tag::TagType::Id3v2);
        lofty::prelude::Accessor::set_title(&mut tag, "Song".to_string());
        lofty::prelude::TagExt::save_to_path(&tag, &plain, lofty::config::WriteOptions::default()).unwrap();
        let out = dir.path().join("cut.mp3");
        trim_mp3(&plain, &out, 0.5, None, &AtomicBool::new(false)).unwrap();
        let (_, all) = decode::read_all(&plain).unwrap();
        let (_, cut) = decode::read_all(&out).unwrap();
        let lost = (all.len() - cut.len()) as f64 / 2.0 / 44_100.0;
        assert!((lost - 0.5).abs() < 0.03, "{lost}");
        assert_eq!(crate::audio::tags::read_tags(&out).unwrap().unwrap().title.as_deref(), Some("Song"));
        assert!(applies(&plain, &AudioEdit { start: 0.5, ..Default::default() }, AudioFormat::Mp3, &AudioOutput::default()));
        assert!(!applies(&plain, &AudioEdit { start: 0.5, gain_db: 1.0, ..Default::default() }, AudioFormat::Mp3, &AudioOutput::default()));
    }
}
