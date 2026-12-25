//! The last way to read a sound: FFmpeg (when it is installed) decodes the first sound track to
//! 32-bit float frames on a pipe. It reads what Symphonia and Windows can't: WavPack, APE, TTA,
//! Musepack, DSD (DSF/DFF, turned into 176.4 kHz PCM), AC-3, DTS, TrueHD and more.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::thread::JoinHandle;

use super::decode::{AudioInfo, AudioReader, Chunk};
use crate::error::MediaError;
use crate::ffmpeg::AudioTrack;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Frames per chunk.
const CHUNK: usize = 4096;
/// DSD is decoded to PCM at this rate (DSD64 / 16).
const DSD_RATE: u32 = 176_400;

/// WAVEFORMATEXTENSIBLE speaker masks of FFmpeg's layout names (0: unknown).
pub fn layout_mask(name: Option<&str>) -> u32 {
    match name.unwrap_or("") {
        "mono" => 0x4,
        "stereo" => 0x3,
        "2.1" => 0xB,
        "3.0" => 0x7,
        "quad" => 0x33,
        "quad(side)" => 0x603,
        "5.0" => 0x37,
        "5.0(side)" => 0x607,
        "5.1" => 0x3F,
        "5.1(side)" => 0x60F,
        "6.1" => 0x13F,
        "7.1" => 0x63F,
        _ => 0,
    }
}

/// The rate frames come out at: DSD is brought down to PCM rates, everything else is kept.
pub fn output_rate(track: &AudioTrack) -> u32 {
    if track.codec_name.starts_with("dsd_") {
        DSD_RATE
    } else {
        track.sample_rate.unwrap_or(48_000)
    }
}

/// What the reader says the sound is, from FFmpeg's reading of the file.
pub fn info_of(track: &AudioTrack, duration: Option<f64>, file_bitrate: Option<u64>) -> AudioInfo {
    let rate = output_rate(track);
    let dsd = track.codec_name.starts_with("dsd_");
    let lossless = dsd || crate::ffmpeg::is_lossless(track);
    AudioInfo {
        sample_rate: rate,
        channels: track.channels.clamp(1, 32) as u16,
        bits: if dsd { Some(1) } else { (lossless && track.bits > 0).then_some(track.bits) },
        lossless,
        codec: track.codec_name.clone(),
        frames: track.duration.or(duration).filter(|d| d.is_finite() && *d > 0.0).map(|d| (d * rate as f64).round() as u64),
        frames_exact: false,
        layout: layout_mask(track.layout.as_deref()),
        bitrate_kbps: track.bitrate.or(file_bitrate).map(|b| (b / 1000) as u32).filter(|&k| k > 0),
        title: None,
        artist: None,
        album: None,
        tags: None,
    }
}

/// The arguments that decode the first sound track from `start` seconds to float frames on stdout.
pub(crate) fn decode_args(path: &Path, start: f64, channels: u16, rate: u32) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = ["-nostdin", "-hide_banner", "-v", "error"].map(Into::into).to_vec();
    if start > 0.0 {
        a.extend(["-ss".into(), format!("{start:.6}").into()]);
    }
    a.extend(["-i".into(), path.as_os_str().to_owned()]);
    a.extend(["-map", "0:a:0", "-vn", "-sn", "-dn", "-f", "f32le"].map(Into::into));
    a.extend(["-ac".into(), channels.to_string().into(), "-ar".into(), rate.to_string().into(), "pipe:1".into()]);
    a
}

pub struct FfmpegReader {
    path: PathBuf,
    ffmpeg: PathBuf,
    info: AudioInfo,
    child: Option<Child>,
    stdout: Option<ChildStdout>,
    errors: Option<JoinHandle<String>>,
    /// Index of the next frame read.
    at: u64,
    /// Bytes of a frame that arrived only in part.
    rest: Vec<u8>,
}

impl FfmpegReader {
    pub fn open(path: &Path) -> Result<FfmpegReader, MediaError> {
        let tools = crate::ffmpeg::require()?;
        let probe = crate::ffmpeg::probe(path)?;
        let track = probe.audio.first().ok_or_else(|| MediaError::Unsupported("there is no sound in this file".into()))?;
        let mut r = FfmpegReader {
            path: path.to_path_buf(),
            ffmpeg: tools.ffmpeg.clone(),
            info: info_of(track, probe.duration, probe.bitrate),
            child: None,
            stdout: None,
            errors: None,
            at: 0,
            rest: Vec::new(),
        };
        r.start(0)?;
        Ok(r)
    }

    fn start(&mut self, frame: u64) -> Result<(), MediaError> {
        self.stop();
        use std::os::windows::process::CommandExt;
        let args = decode_args(&self.path, frame as f64 / self.info.sample_rate as f64, self.info.channels, self.info.sample_rate);
        let mut child = Command::new(&self.ffmpeg)
            .creation_flags(CREATE_NO_WINDOW)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| MediaError::Io(format!("could not start ffmpeg: {e}")))?;
        let mut stderr = child.stderr.take().ok_or_else(|| MediaError::Io("ffmpeg's errors could not be read".into()))?;
        self.stdout = child.stdout.take();
        self.errors = Some(std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Err(e) = stderr.read_to_end(&mut bytes) {
                eprintln!("lumen: reading ffmpeg errors failed: {e}");
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }));
        self.child = Some(child);
        self.at = frame;
        self.rest.clear();
        Ok(())
    }

    fn stop(&mut self) {
        self.stdout = None;
        if let Some(mut c) = self.child.take() {
            if let Err(e) = c.kill() {
                if e.kind() != std::io::ErrorKind::InvalidInput {
                    eprintln!("lumen: could not stop ffmpeg: {e}");
                }
            }
            if let Err(e) = c.wait() {
                eprintln!("lumen: waiting for ffmpeg failed: {e}");
            }
        }
        if let Some(h) = self.errors.take() {
            if h.join().is_err() {
                eprintln!("lumen: reading ffmpeg errors failed");
            }
        }
    }

    /// The decoder ended: an error when FFmpeg failed.
    fn finish(&mut self) -> Result<(), MediaError> {
        self.stdout = None;
        let status = match self.child.take() {
            Some(mut c) => Some(c.wait().map_err(|e| MediaError::Io(format!("ffmpeg: {e}")))?),
            None => None,
        };
        let errors = match self.errors.take() {
            Some(h) => h.join().unwrap_or_default(),
            None => String::new(),
        };
        match status {
            Some(s) if !s.success() => {
                let last = errors.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it stopped").trim().to_string();
                Err(MediaError::Decode(format!("ffmpeg: {last}")))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for FfmpegReader {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AudioReader for FfmpegReader {
    fn info(&self) -> &AudioInfo {
        &self.info
    }

    fn next_chunk(&mut self) -> Result<Option<Chunk>, MediaError> {
        let ch = self.info.channels as usize;
        let frame_bytes = ch * 4;
        let Some(out) = self.stdout.as_mut() else { return Ok(None) };
        let want = CHUNK * frame_bytes;
        let carried = std::mem::take(&mut self.rest);
        let mut bytes = vec![0u8; want];
        bytes[..carried.len()].copy_from_slice(&carried);
        let mut filled = carried.len();
        let mut eof = false;
        while filled < want {
            match out.read(&mut bytes[filled..]) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(MediaError::Io(format!("reading from ffmpeg: {e}"))),
            }
        }
        let whole = filled / frame_bytes * frame_bytes;
        self.rest = bytes[whole..filled].to_vec();
        bytes.truncate(whole);
        if eof {
            self.finish()?;
        }
        if whole == 0 {
            return Ok(None);
        }
        let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let chunk = Chunk { start: self.at, samples };
        self.at += (whole / frame_bytes) as u64;
        Ok(Some(chunk))
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        self.start(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(codec: &str) -> AudioTrack {
        AudioTrack { codec_name: codec.into(), channels: 2, sample_rate: Some(44_100), bits: 24, layout: Some("stereo".into()), ..Default::default() }
    }

    #[test]
    fn describes_lossless_lossy_and_dsd() {
        let wv = info_of(&track("wavpack"), Some(2.0), None);
        assert_eq!((wv.sample_rate, wv.bits, wv.lossless, wv.frames, wv.layout), (44_100, Some(24), true, Some(88_200), 0x3));
        let ac3 = info_of(&AudioTrack { channels: 6, layout: Some("5.1(side)".into()), bitrate: Some(448_000), ..track("ac3") }, None, None);
        assert_eq!((ac3.lossless, ac3.bits, ac3.layout, ac3.bitrate_kbps, ac3.frames), (false, None, 0x60F, Some(448), None));
        let dsd = info_of(&AudioTrack { sample_rate: Some(352_800), ..track("dsd_lsbf_planar") }, Some(1.0), None);
        assert_eq!((dsd.sample_rate, dsd.bits, dsd.lossless, dsd.frames), (176_400, Some(1), true, Some(176_400)));
    }

    #[test]
    fn decode_arguments() {
        let a: Vec<String> = decode_args(Path::new("x.wv"), 1.5, 2, 44_100).iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(a.join(" "), "-nostdin -hide_banner -v error -ss 1.500000 -i x.wv -map 0:a:0 -vn -sn -dn -f f32le -ac 2 -ar 44100 pipe:1");
    }

    #[test]
    fn reads_what_symphonia_cannot_through_ffmpeg() {
        let Some(tools) = crate::ffmpeg::tools() else {
            eprintln!("lumen: ffmpeg is not installed; the FFmpeg reader is not tried");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let wv = dir.path().join("a.wv");
        use std::os::windows::process::CommandExt;
        let made = Command::new(&tools.ffmpeg)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2:sample_rate=44100", "-ac", "2", "-c:a", "wavpack"])
            .arg(&wv)
            .status()
            .unwrap();
        assert!(made.success());
        let mut r = FfmpegReader::open(&wv).unwrap();
        assert_eq!((r.info().codec.as_str(), r.info().sample_rate, r.info().channels, r.info().lossless), ("wavpack", 44_100, 2, true));
        let mut frames = 0u64;
        let mut first = None;
        while let Some(c) = r.next_chunk().unwrap() {
            assert_eq!(c.start, frames);
            first.get_or_insert(c.samples[200]);
            frames += (c.samples.len() / 2) as u64;
        }
        assert_eq!(frames, 88_200);
        // Seeking starts the frames where asked.
        r.seek(44_100).unwrap();
        let c = r.next_chunk().unwrap().unwrap();
        assert_eq!(c.start, 44_100);
        let mut rest = (c.samples.len() / 2) as u64;
        while let Some(c) = r.next_chunk().unwrap() {
            rest += (c.samples.len() / 2) as u64;
        }
        assert_eq!(rest, 44_100);
        // And through decode::open, which ends up here.
        let opened = super::super::decode::open(&wv).unwrap();
        assert_eq!(opened.info().codec, "wavpack");
        assert!(first.unwrap().abs() > 0.0);
    }

    #[test]
    fn layouts() {
        assert_eq!(layout_mask(Some("7.1")), 0x63F);
        assert_eq!(layout_mask(Some("hexagonal")), 0);
        assert_eq!(layout_mask(None), 0);
    }
}
