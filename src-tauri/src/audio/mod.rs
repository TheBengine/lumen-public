//! Sound: reading every common audio format, analysing it (waveform, loudness), and saving an
//! edited version (trim, cuts, volume, normalize, fades, speed) as WAV, FLAC, MP3, AAC or Opus.

pub mod cover;
pub mod decode;
pub mod encode;
pub mod ffmpeg_reader;
pub mod levels;
pub mod loudness;
pub mod limiter;
pub mod mf;
pub mod mix;
pub mod opus_dec;
pub mod queue;
pub mod spectrum;
pub mod stream_copy;
pub mod tags;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};
use serde::{Deserialize, Serialize};

use self::decode::{AudioInfo, AudioReader};
use self::encode::{FlacSink, LossySink, OpusSink, Sink, WavSamples, WavSink};
use self::levels::{LevelMeter, Levels};
use self::limiter::Limiter;
use self::mf::MfFormat;
use self::mix::Mix;
use crate::error::MediaError;
use crate::transcode::TranscodeError;

pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 4.0;
pub const MAX_GAIN_DB: f64 = 24.0;
pub const MAX_FADE_S: f64 = 60.0;
/// Loudness "Normalize" aims for (streaming-service level), and the true peak it never passes.
pub const NORMALIZE_LUFS: f64 = -14.0;
pub const NORMALIZE_PEAK_DB: f64 = -1.0;
const MIN_LENGTH_S: f64 = 0.05;
/// Waveform resolution sent to the app.
pub const WAVEFORM_BUCKETS: usize = 2000;
/// Equal-power crossfade where a cut joins two parts.
const CUT_CROSSFADE_S: f64 = 0.01;
const MAX_CUTS: usize = 500;

/// Formats edited sound can be saved as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    Wav,
    Flac,
    Mp3,
    Aac,
    Opus,
}

impl AudioFormat {
    pub fn extension(self) -> &'static str {
        match self {
            AudioFormat::Wav => "wav",
            AudioFormat::Flac => "flac",
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Aac => "m4a",
            AudioFormat::Opus => "opus",
        }
    }

    /// "Same as source": the source's own format where Lumen can write it; otherwise FLAC for
    /// lossless sound and AAC for lossy sound.
    pub fn same_as(ext: &str, info: &AudioInfo) -> AudioFormat {
        match ext {
            "wav" => AudioFormat::Wav,
            "flac" => AudioFormat::Flac,
            "mp3" => AudioFormat::Mp3,
            "opus" | "ogg" | "oga" | "weba" | "webm" if !info.lossless => AudioFormat::Opus,
            "m4a" | "m4b" | "aac" | "mp4" if !info.lossless => AudioFormat::Aac,
            "aif" | "aiff" | "aifc" => AudioFormat::Wav,
            _ if info.lossless => AudioFormat::Flac,
            _ => AudioFormat::Aac,
        }
    }

    pub fn lossless(self) -> bool {
        matches!(self, AudioFormat::Wav | AudioFormat::Flac)
    }

    /// The bitrate used when none is chosen (kbit/s, all channels).
    pub fn default_kbps(self, channels: u16) -> Option<u32> {
        match self {
            // Windows' MP3 encoder takes at most 128 kbit/s in mono.
            AudioFormat::Mp3 if channels == 1 => Some(MP3_MONO_MAX_KBPS),
            AudioFormat::Mp3 => Some(320),
            AudioFormat::Aac => Some(192),
            AudioFormat::Opus => Some(128 * channels.clamp(1, 2) as u32),
            AudioFormat::Wav | AudioFormat::Flac => None,
        }
    }
}

/// What to do to a sound. Times are seconds in the source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioEdit {
    pub start: f64,
    pub end: Option<f64>,
    /// Parts removed from inside the kept part, `[from, to)` in source seconds; sorted, apart.
    pub cuts: Vec<[f64; 2]>,
    /// Extra gain in dB (after Normalize).
    pub gain_db: f64,
    pub normalize: bool,
    /// Seconds, in the saved sound's time.
    pub fade_in: f64,
    pub fade_out: f64,
    /// Playback speed (1 = unchanged); the pitch follows.
    pub speed: f64,
    /// Peaks are limited to -1 dBFS (look-ahead limiter) instead of clipping.
    pub limit: bool,
}

impl Default for AudioEdit {
    fn default() -> Self {
        AudioEdit { start: 0.0, end: None, cuts: Vec::new(), gain_db: 0.0, normalize: false, fade_in: 0.0, fade_out: 0.0, speed: 1.0, limit: false }
    }
}

impl AudioEdit {
    pub fn validate(&self) -> Result<(), MediaError> {
        let bad = |what: &str| Err(MediaError::Unsupported(format!("audio edit: {what}")));
        let finite = [self.start, self.gain_db, self.fade_in, self.fade_out, self.speed].iter().all(|v| v.is_finite());
        if !finite || self.start < 0.0 {
            return bad("a value is not valid");
        }
        if !(MIN_SPEED..=MAX_SPEED).contains(&self.speed) {
            return bad("the speed must be between 0.25 and 4");
        }
        if self.gain_db.abs() > MAX_GAIN_DB {
            return bad("the volume change must be within 24 dB");
        }
        if !(0.0..=MAX_FADE_S).contains(&self.fade_in) || !(0.0..=MAX_FADE_S).contains(&self.fade_out) {
            return bad("fades must be between 0 and 60 seconds");
        }
        if let Some(end) = self.end {
            if !end.is_finite() || end - self.start < MIN_LENGTH_S {
                return bad("the clip is too short");
            }
        }
        if self.cuts.len() > MAX_CUTS {
            return bad("too many cuts");
        }
        let mut at = self.start;
        for &[a, b] in &self.cuts {
            if !a.is_finite() || !b.is_finite() || b <= a || a < at || self.end.is_some_and(|e| b > e) {
                return bad("the cuts must be inside the kept part, in order and apart");
            }
            if a > at && a - at < MIN_LENGTH_S {
                return bad("a part between cuts is too short");
            }
            at = b;
        }
        if let Some(e) = self.end {
            if e > at && e - at < MIN_LENGTH_S {
                return bad("a part between cuts is too short");
            }
            if self.kept_ranges().iter().all(|&(a, b)| b.is_some_and(|b| b <= a)) {
                return bad("nothing is left after the cuts");
            }
        }
        Ok(())
    }

    /// Only the samples' range changes (or nothing): lossless output can be bit-exact.
    pub fn is_trim_only(&self) -> bool {
        self.gain_db == 0.0
            && !self.normalize
            && self.fade_in == 0.0
            && self.fade_out == 0.0
            && self.speed == 1.0
            && self.cuts.is_empty()
            && !self.limit
    }

    pub fn is_unchanged(&self) -> bool {
        self.is_trim_only() && self.start == 0.0 && self.end.is_none()
    }

    /// The kept parts in source seconds (`None`: to the end), without empty ones.
    pub fn kept_ranges(&self) -> Vec<(f64, Option<f64>)> {
        let mut out = Vec::new();
        let mut at = self.start;
        for &[a, b] in &self.cuts {
            if a > at {
                out.push((at, Some(a)));
            }
            at = b;
        }
        if self.end.is_none_or(|e| e > at) {
            out.push((at, self.end));
        }
        out
    }
}

/// How a saved sound is encoded. Every field left out keeps today's choice: the source's rate,
/// bit depth and channels (lossy: 44.1/48 kHz, at most stereo) and the format's default bitrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioOutput {
    /// kbit/s for MP3 (128–320), AAC (96–192) and Opus (32–512, all channels).
    pub bitrate_kbps: Option<u32>,
    /// WAV 16, 24 or 32 (float); FLAC 16 or 24.
    pub bits: Option<u32>,
    pub sample_rate: Option<u32>,
    /// 1 (mono) or 2 (stereo).
    pub channels: Option<u16>,
}

pub const MP3_KBPS: [u32; 6] = [128, 160, 192, 224, 256, 320];
pub const MP3_MONO_MAX_KBPS: u32 = 128;
pub const AAC_KBPS: [u32; 4] = [96, 128, 160, 192];
pub const LOSSLESS_RATES: [u32; 7] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 22_050];

impl AudioOutput {
    pub fn validate(&self, format: AudioFormat) -> Result<(), MediaError> {
        let bad = |what: &str| Err(MediaError::Unsupported(format!("output: {what}")));
        if self.channels.is_some_and(|c| c != 1 && c != 2) {
            return bad("channels must be mono or stereo");
        }
        match (format, self.bitrate_kbps) {
            (AudioFormat::Mp3, Some(k)) if !MP3_KBPS.contains(&k) => return bad("MP3 bitrates are 128 to 320 kbit/s"),
            (AudioFormat::Aac, Some(k)) if !AAC_KBPS.contains(&k) => return bad("AAC bitrates are 96 to 192 kbit/s"),
            (AudioFormat::Opus, Some(k)) if !(32..=512).contains(&k) => return bad("Opus bitrates are 32 to 512 kbit/s"),
            (AudioFormat::Wav | AudioFormat::Flac, Some(_)) => return bad("lossless formats have no bitrate"),
            _ => {}
        }
        match (format, self.bits) {
            (_, None) => {}
            (AudioFormat::Wav, Some(16 | 24 | 32)) | (AudioFormat::Flac, Some(16 | 24)) => {}
            _ => return bad("that bit depth can't be written in this format"),
        }
        match (format, self.sample_rate) {
            (_, None) => {}
            (AudioFormat::Mp3 | AudioFormat::Aac, Some(44_100 | 48_000)) => {}
            (AudioFormat::Wav | AudioFormat::Flac, Some(r)) if LOSSLESS_RATES.contains(&r) => {}
            _ => return bad("that sample rate can't be written in this format"),
        }
        Ok(())
    }
}

/// The gain Normalize applies: up or down to [`NORMALIZE_LUFS`], but never past
/// [`NORMALIZE_PEAK_DB`] (true peak). Silence (no measurable loudness) is left alone.
pub fn normalize_gain_db(loudness: Option<f64>, peak_db: Option<f64>) -> f64 {
    match loudness {
        Some(l) if l.is_finite() => {
            let by_loudness = NORMALIZE_LUFS - l;
            let by_peak = peak_db.filter(|p| p.is_finite()).map_or(by_loudness, |p| NORMALIZE_PEAK_DB - p);
            by_loudness.min(by_peak)
        }
        _ => 0.0,
    }
}

/// A sound file as the app shows it: what it is, its waveform and its loudness.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub info: AudioInfo,
    /// Seconds (from the decoded samples).
    pub duration: f64,
    /// Decoded frames (exact).
    pub frames: u64,
    /// Per bucket of equal length: the lowest and highest sample over all channels.
    pub peaks: Vec<[f32; 2]>,
    /// Integrated loudness (EBU R128), LUFS; `None` for silence.
    pub loudness: Option<f64>,
    /// Highest sample, dBFS; `None` for digital silence.
    pub peak_db: Option<f64>,
    /// Highest true (inter-sample) peak, dBFS.
    pub true_peak_db: Option<f64>,
    /// Everything measured, for later questions about parts of the sound (kept in Rust).
    #[serde(skip)]
    pub levels: Arc<Levels>,
}

impl Analysis {
    pub fn from_levels(mut info: AudioInfo, levels: Levels) -> Analysis {
        let whole = levels.whole();
        // The decoded count is exact: it replaces the container's estimate.
        info.frames = Some(levels.frames);
        info.frames_exact = true;
        Analysis {
            duration: levels.duration(),
            frames: levels.frames,
            peaks: levels::fold(&levels.blocks, WAVEFORM_BUCKETS),
            loudness: whole.loudness,
            peak_db: whole.peak_db,
            true_peak_db: whole.true_peak_db,
            info,
            levels: Arc::new(levels),
        }
    }

    /// The gain Normalize applies to the kept parts of `edit` (the same rule the saved file gets).
    pub fn normalize_for(&self, edit: &AudioEdit) -> (f64, levels::RangeLevels) {
        let d = self.duration;
        let ranges: Vec<(f64, f64)> = edit.kept_ranges().into_iter().map(|(a, b)| (a, b.unwrap_or(d).min(d))).collect();
        let m = self.levels.measure(&ranges);
        (normalize_gain_db(m.loudness, m.true_peak_db.or(m.peak_db)), m)
    }
}

/// Opens `path` positioned at or before frame `from`. Seeking is checked: when a format can't
/// seek, or lands after `from` or at the end, the file is read from the start instead.
fn open_at(path: &Path, from: u64) -> Result<(Box<dyn AudioReader>, Option<decode::Chunk>), MediaError> {
    let mut reader = decode::open(path)?;
    if from == 0 {
        return Ok((reader, None));
    }
    match reader.seek(from).and_then(|()| reader.next_chunk()) {
        Ok(Some(first)) if first.start <= from => return Ok((reader, Some(first))),
        Ok(_) => {}
        Err(e) => eprintln!("lumen: seeking in {} failed ({e}); reading from the start", path.display()),
    }
    Ok((decode::open(path)?, None))
}

/// Calls `f` with every decoded run of frames inside `[from, to)` (frame indices), trimmed exactly.
fn for_each_in<F>(path: &Path, from: u64, to: Option<u64>, cancel: &AtomicBool, mut f: F) -> Result<(), TranscodeError>
where
    F: FnMut(&[f32], u64) -> Result<(), MediaError>,
{
    let (mut reader, mut first) = open_at(path, from).map_err(TranscodeError::Failed)?;
    let ch = reader.info().channels as usize;
    loop {
        let chunk = match first.take() {
            Some(c) => c,
            None => match reader.next_chunk().map_err(TranscodeError::Failed)? {
                Some(c) => c,
                None => break,
            },
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscodeError::Cancelled);
        }
        let n = (chunk.samples.len() / ch) as u64;
        let (a, b) = (chunk.start, chunk.start + n);
        if b <= from {
            continue;
        }
        if to.is_some_and(|t| a >= t) {
            break;
        }
        let lo = from.saturating_sub(a) as usize;
        let hi = to.map_or(n, |t| t.min(b) - a) as usize;
        f(&chunk.samples[lo * ch..hi * ch], a + lo as u64).map_err(TranscodeError::Failed)?;
        if to.is_some_and(|t| b >= t) {
            break;
        }
    }
    Ok(())
}

/// Progress of an analysis: the fraction done, and now and then the waveform so far (buckets of
/// the whole sound's [`WAVEFORM_BUCKETS`], from the start).
pub type AnalyzeProgress<'a> = &'a dyn Fn(f32, Option<Vec<[f32; 2]>>);

/// Decodes all of `path`: waveform, loudness and peaks. `cancel` stops it.
pub fn analyze(path: &Path, cancel: &AtomicBool, progress: AnalyzeProgress) -> Result<Analysis, TranscodeError> {
    let info = decode::open(path).map_err(TranscodeError::Failed)?.info().clone();
    let ch = info.channels as usize;
    let mut meter = LevelMeter::new(info.sample_rate, &mix::speakers(info.layout, ch)).map_err(TranscodeError::Failed)?;
    let estimate = info.frames.unwrap_or(0);
    let mut next_report = 0.05f32;
    for_each_in(path, 0, None, cancel, |samples, _| {
        meter.add(samples)?;
        if estimate > 0 {
            let done = (meter.frames() as f64 / estimate as f64).min(1.0) as f32;
            if done >= next_report {
                next_report = done + 0.05;
                // Buckets the whole sound will have, so far as decoded.
                let total_blocks = (estimate as usize).div_ceil(levels::BLOCK).max(1);
                let buckets = WAVEFORM_BUCKETS.min(total_blocks);
                let have = ((meter.blocks().len() * buckets) / total_blocks).min(buckets);
                let peaks = if have > 0 {
                    levels::fold(&meter.blocks()[..(have * total_blocks / buckets).min(meter.blocks().len())], have)
                } else {
                    Vec::new()
                };
                progress(done, Some(peaks));
            }
        }
        Ok(())
    })?;
    let levels = meter.finish().map_err(TranscodeError::Failed)?;
    progress(1.0, None);
    Ok(Analysis::from_levels(info, levels))
}

/// Streams planar audio through a high-quality sinc resampler at a fixed ratio.
struct Resample {
    inner: SincFixedIn<f32>,
    channels: usize,
    planar: Vec<Vec<f32>>,
    /// Output frames still to drop (the filter's delay).
    skip: usize,
    in_frames: u64,
    out_frames: u64,
    ratio: f64,
}

const RESAMPLE_CHUNK: usize = 4096;

impl Resample {
    fn new(ratio: f64, channels: usize) -> Result<Resample, MediaError> {
        let params = SincInterpolationParameters {
            sinc_len: 256,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 256,
            window: WindowFunction::BlackmanHarris2,
        };
        let inner = SincFixedIn::<f32>::new(ratio, 1.0, params, RESAMPLE_CHUNK, channels)
            .map_err(|e| MediaError::Io(format!("resampler: {e}")))?;
        let skip = inner.output_delay();
        Ok(Resample { inner, channels, planar: vec![Vec::new(); channels], skip, in_frames: 0, out_frames: 0, ratio })
    }

    fn interleave(&mut self, out: Vec<Vec<f32>>, limit: Option<u64>, dest: &mut Vec<f32>) {
        let n = out.first().map_or(0, |c| c.len());
        let start = self.skip.min(n);
        self.skip -= start;
        let mut end = n;
        if let Some(l) = limit {
            end = end.min(start + l.saturating_sub(self.out_frames) as usize);
        }
        for i in start..end {
            for c in &out {
                dest.push(c[i]);
            }
        }
        self.out_frames += end.saturating_sub(start) as u64;
    }

    fn push(&mut self, samples: &[f32]) -> Result<Vec<f32>, MediaError> {
        for f in samples.chunks_exact(self.channels) {
            for (c, &x) in f.iter().enumerate() {
                self.planar[c].push(x);
            }
        }
        self.in_frames += (samples.len() / self.channels) as u64;
        let mut dest = Vec::new();
        while self.planar[0].len() >= self.inner.input_frames_next() {
            let need = self.inner.input_frames_next();
            let chunk: Vec<Vec<f32>> = self.planar.iter_mut().map(|c| c.drain(..need).collect()).collect();
            let out = self.inner.process(&chunk, None).map_err(|e| MediaError::Io(format!("resampler: {e}")))?;
            self.interleave(out, None, &mut dest);
        }
        Ok(dest)
    }

    fn finish(&mut self) -> Result<Vec<f32>, MediaError> {
        let expected = (self.in_frames as f64 * self.ratio).round() as u64;
        let mut dest = Vec::new();
        let rest: Vec<Vec<f32>> = self.planar.iter_mut().map(std::mem::take).collect();
        let out = self.inner.process_partial(Some(&rest), None).map_err(|e| MediaError::Io(format!("resampler: {e}")))?;
        self.interleave(out, Some(expected), &mut dest);
        let mut guard = 0;
        while self.out_frames < expected && guard < 64 {
            let out = self.inner.process_partial::<Vec<f32>>(None, None).map_err(|e| MediaError::Io(format!("resampler: {e}")))?;
            self.interleave(out, Some(expected), &mut dest);
            guard += 1;
        }
        Ok(dest)
    }
}

/// Half-cosine fade from 0 to 1.
fn fade_curve(t: f64) -> f32 {
    (0.5 - 0.5 * (std::f64::consts::PI * t.clamp(0.0, 1.0)).cos()) as f32
}

fn gain(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// What a save needs besides the edit.
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    pub output: AudioOutput,
    /// The source's analysis when it is known (spares a decoding pass).
    pub analysis: Option<Analysis>,
    /// Copy the source's tags and pictures into the saved file.
    pub copy_tags: bool,
}

/// Saves `source` with `edit` applied as `format` at `target` (which must not exist). `progress`
/// gets 0.0–1.0; `cancel` is checked between chunks. On any error or cancel `target` is removed.
pub fn export(
    source: &Path,
    target: &Path,
    edit: &AudioEdit,
    format: AudioFormat,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<(), TranscodeError> {
    let opts = ExportOptions { copy_tags: true, ..Default::default() };
    export_with(source, target, edit, format, &opts, cancel, progress).map(|_| ())
}

/// [`export`] with output choices. Returns the analysis it had to make, if any (for the cache).
pub fn export_with(
    source: &Path,
    target: &Path,
    edit: &AudioEdit,
    format: AudioFormat,
    opts: &ExportOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<Option<Analysis>, TranscodeError> {
    let result = run(source, target, edit, format, opts, cancel, progress);
    if result.is_err() {
        match std::fs::remove_file(target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("lumen: could not remove partial {}: {e}", target.display()),
        }
    }
    result
}

/// Where the edit's pipeline writes: gain and fades on the joined timeline, channel mix,
/// resampling, the encoder.
struct Writer {
    exact: bool,
    level: f32,
    fade_in: u64,
    fade_out: u64,
    /// Joined length in source frames, when known.
    length: Option<u64>,
    ch: usize,
    mix: Mix,
    resampler: Option<Resample>,
    /// After the mix and resampling, just before the encoder.
    limiter: Option<Limiter>,
    sink: Box<dyn Sink>,
    /// Joined frames written so far.
    at: u64,
}

impl Writer {
    fn push(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        if samples.is_empty() {
            return Ok(());
        }
        let n = (samples.len() / self.ch) as u64;
        let mut buf = samples.to_vec();
        if !self.exact {
            for (i, frame) in buf.chunks_exact_mut(self.ch).enumerate() {
                let p = self.at + i as u64;
                let mut g = self.level;
                if p < self.fade_in {
                    g *= fade_curve(p as f64 / self.fade_in as f64);
                }
                if let Some(len) = self.length {
                    let left = len.saturating_sub(p + 1);
                    if left < self.fade_out {
                        g *= fade_curve(left as f64 / self.fade_out as f64);
                    }
                }
                if g != 1.0 {
                    frame.iter_mut().for_each(|x| *x *= g);
                }
            }
        }
        self.at += n;
        if !self.mix.is_identity() {
            buf = self.mix.apply(&buf);
        }
        let out = match &mut self.resampler {
            Some(r) => r.push(&buf)?,
            None => buf,
        };
        self.write(out)
    }

    fn write(&mut self, out: Vec<f32>) -> Result<(), MediaError> {
        match &mut self.limiter {
            Some(l) => self.sink.write(&l.process(&out)),
            None => self.sink.write(&out),
        }
    }

    /// Writes what the resampler and the limiter still hold; returns the sink to finish.
    fn flush(mut self) -> Result<Box<dyn Sink>, MediaError> {
        if let Some(r) = &mut self.resampler {
            let tail = r.finish()?;
            self.write(tail)?;
        }
        if let Some(l) = &mut self.limiter {
            let tail = l.finish();
            self.sink.write(&tail)?;
        }
        Ok(self.sink)
    }
}

/// Joins the kept parts with a short equal-power crossfade at each cut.
struct Joiner {
    ch: usize,
    xfade: usize,
    /// The end of the previous part, waiting for the next part's start.
    held: Vec<f32>,
    /// The start of this part, collected to crossfade with `held`.
    head: Vec<f32>,
    /// The end of this part kept back (not the last part).
    tail: Vec<f32>,
    last: bool,
}

impl Joiner {
    fn begin(&mut self, last: bool) {
        self.held = std::mem::take(&mut self.tail);
        self.head.clear();
        self.last = last;
    }

    fn crossfade(&mut self, w: &mut Writer) -> Result<(), MediaError> {
        let m = self.head.len() / self.ch;
        let mut out = Vec::with_capacity(self.head.len());
        for i in 0..m {
            let t = std::f32::consts::FRAC_PI_2 * (i as f32 + 0.5) / m as f32;
            let (a, b) = (t.cos(), t.sin());
            for c in 0..self.ch {
                out.push(self.held[i * self.ch + c] * a + self.head[i * self.ch + c] * b);
            }
        }
        self.held.clear();
        self.head.clear();
        w.push(&out)
    }

    fn feed(&mut self, mut samples: &[f32], w: &mut Writer) -> Result<(), MediaError> {
        if !self.held.is_empty() {
            let want = self.held.len() - self.head.len();
            let take = want.min(samples.len());
            self.head.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.head.len() < self.held.len() {
                return Ok(());
            }
            self.crossfade(w)?;
        }
        if self.last {
            return w.push(samples);
        }
        let keep = self.xfade * self.ch;
        self.tail.extend_from_slice(samples);
        if self.tail.len() > keep {
            let rest = self.tail.split_off(self.tail.len() - keep);
            let ready = std::mem::replace(&mut self.tail, rest);
            w.push(&ready)?;
        }
        Ok(())
    }

    /// The part ended; a part shorter than the crossfade is faded over what there is.
    fn end(&mut self, w: &mut Writer) -> Result<(), MediaError> {
        if !self.held.is_empty() {
            let m = self.head.len();
            self.held.truncate(m);
            self.crossfade(w)?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    source: &Path,
    target: &Path,
    edit: &AudioEdit,
    format: AudioFormat,
    opts: &ExportOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<Option<Analysis>, TranscodeError> {
    edit.validate().map_err(TranscodeError::Failed)?;
    opts.output.validate(format).map_err(TranscodeError::Failed)?;
    let info = decode::open(source).map_err(TranscodeError::Failed)?.info().clone();
    let (rate, ch) = (info.sample_rate, info.channels as usize);
    let frame = |s: f64| (s * rate as f64).round() as u64;
    let ranges: Vec<(u64, Option<u64>)> = edit.kept_ranges().into_iter().map(|(a, b)| (frame(a), b.map(frame))).collect();
    let open_end = ranges.last().is_some_and(|r| r.1.is_none());

    // The analysis answers loudness and the exact length; decode it first only when it is needed
    // and not known (reported as the first half of the progress).
    let needs_analysis = edit.normalize || (open_end && !info.frames_exact && (edit.fade_out > 0.0 || ranges.len() > 1));
    let mut made = None;
    let analysis = match (&opts.analysis, needs_analysis) {
        (Some(a), _) => Some(a),
        (None, true) => {
            let half = |f: f32, _: Option<Vec<[f32; 2]>>| progress(f * 0.5);
            made = Some(analyze(source, cancel, &half)?);
            made.as_ref()
        }
        (None, false) => None,
    };
    let base = if made.is_some() { 0.5 } else { 0.0 };
    let total_frames = analysis.map(|a| a.frames).or(info.frames);
    let norm_db = match analysis {
        Some(a) if edit.normalize => a.normalize_for(edit).0,
        _ => 0.0,
    };
    let lengths: Vec<Option<u64>> = ranges.iter().map(|&(a, b)| b.or(total_frames).map(|b| b.saturating_sub(a))).collect();
    let xfade = (CUT_CROSSFADE_S * rate as f64).round() as u64;
    let joined = if lengths.iter().all(Option::is_some) {
        let l: Vec<u64> = lengths.iter().map(|l| l.unwrap_or(0)).collect();
        let joins: u64 = l.windows(2).map(|w| xfade.min(w[0]).min(w[1])).sum();
        Some(l.iter().sum::<u64>().saturating_sub(joins))
    } else {
        None
    };
    // An exact length is needed to end a fade-out at zero.
    let length = if info.frames_exact || analysis.is_some() || !open_end { joined } else { None };

    // Output layout and rate.
    let out_ch = match opts.output.channels {
        Some(c) => c as usize,
        None if format.lossless() => ch,
        None => ch.min(2),
    };
    let out_rate = match (format, opts.output.sample_rate) {
        (AudioFormat::Opus, _) => 48_000,
        (_, Some(r)) => r,
        (AudioFormat::Wav | AudioFormat::Flac, None) => rate,
        (AudioFormat::Mp3 | AudioFormat::Aac, None) => {
            if rate % 11_025 == 0 {
                44_100
            } else {
                48_000
            }
        }
    };
    let ratio = out_rate as f64 / (rate as f64 * edit.speed);
    let mix = Mix::new(ch, out_ch, info.layout);
    let wav_kind = match opts.output.bits {
        Some(16) => WavSamples::Int16,
        Some(24) => WavSamples::Int24,
        Some(_) => WavSamples::Float32,
        None if info.codec.starts_with("pcm_f") => WavSamples::Float32,
        None => match info.bits {
            Some(b) if b <= 16 && info.lossless => WavSamples::Int16,
            Some(32) if info.lossless => WavSamples::Int32,
            _ => WavSamples::Int24,
        },
    };
    let flac_bits = match (opts.output.bits, info.bits) {
        (Some(b), _) => b,
        (None, Some(b)) if b <= 16 && info.lossless => 16,
        _ => 24,
    };
    let narrower = |bits: u32| !info.lossless || info.codec.starts_with("pcm_f") || info.bits.is_some_and(|b| b > bits);
    let exact = edit.is_trim_only() && ratio == 1.0 && mix.is_identity();
    let kbps = opts.output.bitrate_kbps.or(format.default_kbps(out_ch as u16)).unwrap_or(0);
    if format == AudioFormat::Mp3 && out_ch == 1 && kbps > MP3_MONO_MAX_KBPS {
        return Err(TranscodeError::Failed(MediaError::Unsupported("MP3 in mono is at most 128 kbit/s".into())));
    }
    let sink: Box<dyn Sink> = match format {
        AudioFormat::Wav => {
            let dither = !exact || (wav_kind != WavSamples::Float32 && narrower(wav_kind_bits(wav_kind)));
            let mut s = WavSink::create(target, out_rate, out_ch as u16, wav_kind, dither).map_err(TranscodeError::Failed)?;
            if out_ch == ch {
                s.set_layout(info.layout);
            }
            Box::new(s)
        }
        AudioFormat::Flac => {
            let dither = !exact || narrower(flac_bits);
            Box::new(FlacSink::create(target, out_rate, out_ch as u16, flac_bits, dither).map_err(TranscodeError::Failed)?)
        }
        AudioFormat::Mp3 => Box::new(LossySink::create(target, MfFormat::Mp3, out_rate, out_ch as u16, kbps).map_err(TranscodeError::Failed)?),
        AudioFormat::Aac => Box::new(LossySink::create(target, MfFormat::Aac, out_rate, out_ch as u16, kbps).map_err(TranscodeError::Failed)?),
        AudioFormat::Opus => Box::new(OpusSink::create(target, out_ch as u16, rate, kbps).map_err(TranscodeError::Failed)?),
    };
    let mut writer = Writer {
        exact,
        level: gain(norm_db + edit.gain_db),
        // Fades are given in the saved sound's time; in source frames they are `speed` times longer.
        fade_in: (edit.fade_in * edit.speed * rate as f64) as u64,
        fade_out: (edit.fade_out * edit.speed * rate as f64) as u64,
        length,
        ch,
        mix,
        resampler: if ratio == 1.0 { None } else { Some(Resample::new(ratio, out_ch).map_err(TranscodeError::Failed)?) },
        limiter: edit.limit.then(|| Limiter::new(out_rate, out_ch, limiter::CEILING)),
        sink,
        at: 0,
    };
    let mut joiner = Joiner { ch, xfade: xfade as usize, held: Vec::new(), head: Vec::new(), tail: Vec::new(), last: false };
    let total = lengths.iter().map(|l| l.unwrap_or(0)).sum::<u64>().max(1);
    let mut done = 0u64;
    let count = ranges.len();
    for (i, &(from, to)) in ranges.iter().enumerate() {
        joiner.begin(i + 1 == count);
        for_each_in(source, from, to, cancel, |samples, _| {
            joiner.feed(samples, &mut writer)?;
            done += (samples.len() / ch) as u64;
            progress(base + (1.0 - base) * (done as f64 / total as f64).min(1.0) as f32);
            Ok(())
        })?;
        joiner.end(&mut writer).map_err(TranscodeError::Failed)?;
    }
    let sink = writer.flush().map_err(TranscodeError::Failed)?;
    if done == 0 {
        return Err(TranscodeError::Failed(MediaError::Unsupported("there is no sound in that part".into())));
    }
    sink.finish().map_err(TranscodeError::Failed)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(TranscodeError::Cancelled);
    }
    if opts.copy_tags {
        tags::copy_tags(source, target, !edit.is_trim_only()).map_err(TranscodeError::Failed)?;
    }
    progress(1.0);
    Ok(made)
}

fn wav_kind_bits(kind: WavSamples) -> u32 {
    match kind {
        WavSamples::Int16 => 16,
        WavSamples::Int24 => 24,
        WavSamples::Int32 | WavSamples::Float32 => 32,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sine_wav(path: &Path, rate: u32, channels: u16, kind: WavSamples, seconds: f64) {
        let mut s = WavSink::create(path, rate, channels, kind, false).unwrap();
        let n = (rate as f64 * seconds) as usize;
        let samples: Vec<f32> = (0..n)
            .flat_map(|i| {
                let x = (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.25;
                std::iter::repeat_n(x, channels as usize)
            })
            .collect();
        s.write(&samples).unwrap();
        Box::new(s).finish().unwrap();
    }

    fn no_progress(_: f32, _: Option<Vec<[f32; 2]>>) {}

    fn save(src: &Path, out: &Path, edit: &AudioEdit, format: AudioFormat, output: AudioOutput) {
        let opts = ExportOptions { output, analysis: None, copy_tags: true };
        export_with(src, out, edit, format, &opts, &AtomicBool::new(false), &|_| {}).unwrap_or_else(|e| panic!("{format:?}: {e:?}"));
    }

    #[test]
    fn edit_validation() {
        assert!(AudioEdit::default().validate().is_ok());
        assert!(AudioEdit::default().is_unchanged());
        assert!(AudioEdit { speed: 5.0, ..Default::default() }.validate().is_err());
        assert!(AudioEdit { gain_db: 30.0, ..Default::default() }.validate().is_err());
        assert!(AudioEdit { fade_in: -1.0, ..Default::default() }.validate().is_err());
        assert!(AudioEdit { start: 1.0, end: Some(1.01), ..Default::default() }.validate().is_err());
        let parsed: AudioEdit = serde_json::from_str(r#"{"start":1,"gainDb":-3,"normalize":true}"#).unwrap();
        assert_eq!(parsed, AudioEdit { start: 1.0, gain_db: -3.0, normalize: true, ..Default::default() });
        // Cuts: inside, in order, leaving parts of at least 50 ms.
        let cut = |cuts: Vec<[f64; 2]>| AudioEdit { start: 1.0, end: Some(9.0), cuts, ..Default::default() };
        assert!(cut(vec![[2.0, 3.0], [4.0, 5.0]]).validate().is_ok());
        assert!(cut(vec![[4.0, 5.0], [2.0, 3.0]]).validate().is_err());
        assert!(cut(vec![[0.5, 3.0]]).validate().is_err());
        assert!(cut(vec![[2.0, 9.5]]).validate().is_err());
        assert!(cut(vec![[2.0, 3.0], [3.01, 4.0]]).validate().is_err());
        assert!(cut(vec![[1.0, 9.0]]).validate().is_err());
        assert_eq!(cut(vec![[1.0, 2.0], [4.0, 5.0]]).kept_ranges(), vec![(2.0, Some(4.0)), (5.0, Some(9.0))]);
        assert!(!cut(vec![[2.0, 3.0]]).is_trim_only());
    }

    #[test]
    fn output_validation() {
        let o = |bitrate_kbps, bits, sample_rate, channels| AudioOutput { bitrate_kbps, bits, sample_rate, channels };
        assert!(o(Some(192), None, None, None).validate(AudioFormat::Mp3).is_ok());
        assert!(o(Some(200), None, None, None).validate(AudioFormat::Mp3).is_err());
        assert!(o(Some(256), None, None, None).validate(AudioFormat::Aac).is_err());
        assert!(o(Some(64), None, None, Some(1)).validate(AudioFormat::Opus).is_ok());
        assert!(o(None, Some(32), Some(96_000), None).validate(AudioFormat::Wav).is_ok());
        assert!(o(None, Some(32), None, None).validate(AudioFormat::Flac).is_err());
        assert!(o(None, None, Some(96_000), None).validate(AudioFormat::Mp3).is_err());
        assert!(o(None, None, None, Some(3)).validate(AudioFormat::Wav).is_err());
        assert!(o(Some(128), None, None, None).validate(AudioFormat::Flac).is_err());
    }

    #[test]
    fn normalize_respects_loudness_and_peak() {
        assert_eq!(normalize_gain_db(Some(-20.0), Some(-10.0)), 6.0);
        assert_eq!(normalize_gain_db(Some(-20.0), Some(-3.0)), 2.0);
        assert_eq!(normalize_gain_db(Some(-8.0), Some(-0.5)), -6.0);
        assert_eq!(normalize_gain_db(None, Some(-100.0)), 0.0);
        assert_eq!(normalize_gain_db(Some(-20.0), None), 6.0);
    }

    #[test]
    fn wav_round_trip_trim_is_bit_exact() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 2, WavSamples::Int16, 1.0);
        let (info, all) = decode::read_all(&src).unwrap();
        assert_eq!((info.sample_rate, info.channels, info.bits, info.lossless, info.frames_exact), (44_100, 2, Some(16), true, true));
        let out = dir.path().join("b.wav");
        let edit = AudioEdit { start: 0.25, end: Some(0.75), ..Default::default() };
        export(&src, &out, &edit, AudioFormat::Wav, &AtomicBool::new(false), &|_| {}).unwrap();
        let (_, cut) = decode::read_all(&out).unwrap();
        let from = (0.25 * 44_100.0) as usize * 2;
        assert_eq!(cut.len(), 22_050 * 2);
        assert_eq!(cut, all[from..from + 22_050 * 2]);
    }

    #[test]
    fn int32_and_float_wav_keep_their_sample_format() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, codec, bits) in [(WavSamples::Int32, "pcm_s32le", 32), (WavSamples::Float32, "pcm_f32le", 32)] {
            let src = dir.path().join(format!("{codec}.wav"));
            sine_wav(&src, 48_000, 2, kind, 0.3);
            let (info, a) = decode::read_all(&src).unwrap();
            assert_eq!((info.codec.as_str(), info.bits), (codec, Some(bits)));
            let out = dir.path().join(format!("{codec}-cut.wav"));
            export(&src, &out, &AudioEdit { start: 0.1, ..Default::default() }, AudioFormat::Wav, &AtomicBool::new(false), &|_| {}).unwrap();
            let (back, b) = decode::read_all(&out).unwrap();
            assert_eq!(back.codec, codec);
            assert_eq!(b[..], a[4800 * 2..]);
        }
    }

    #[test]
    fn flac_keeps_hi_res_and_is_lossless() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 96_000, 2, WavSamples::Int24, 0.5);
        let out = dir.path().join("a.flac");
        export(&src, &out, &AudioEdit::default(), AudioFormat::Flac, &AtomicBool::new(false), &|_| {}).unwrap();
        let (a_info, a) = decode::read_all(&src).unwrap();
        let (b_info, b) = decode::read_all(&out).unwrap();
        assert_eq!((b_info.sample_rate, b_info.bits, b_info.codec.as_str()), (96_000, Some(24), "flac"));
        assert_eq!(a_info.bits, Some(24));
        assert_eq!(a, b);
    }

    #[test]
    fn speed_gain_and_fades_change_length_and_level() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 48_000, 1, WavSamples::Int16, 2.0);
        let out = dir.path().join("b.wav");
        let edit = AudioEdit { speed: 2.0, gain_db: -6.0, fade_in: 0.2, fade_out: 0.2, ..Default::default() };
        export(&src, &out, &edit, AudioFormat::Wav, &AtomicBool::new(false), &|_| {}).unwrap();
        let (info, s) = decode::read_all(&out).unwrap();
        assert_eq!(info.sample_rate, 48_000);
        assert!((s.len() as i64 - 48_000).abs() <= 2, "{}", s.len());
        let peak = s.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!((0.11..0.14).contains(&peak), "{peak}");
        assert!(s[0].abs() < 0.001 && s[s.len() - 1].abs() < 0.001);
    }

    #[test]
    fn cuts_remove_parts_and_join_smoothly() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 2, WavSamples::Int16, 3.0);
        let out = dir.path().join("b.wav");
        let edit = AudioEdit { cuts: vec![[0.5, 1.5], [2.0, 2.5]], ..Default::default() };
        export(&src, &out, &edit, AudioFormat::Wav, &AtomicBool::new(false), &|_| {}).unwrap();
        let (_, s) = decode::read_all(&out).unwrap();
        // 3 s - 1.5 s cut, minus a 10 ms crossfade at each of the two joins.
        let want = (1.5 * 44_100.0) as i64 - 2 * 441;
        assert!((s.len() as i64 / 2 - want).abs() <= 2, "{} vs {want}", s.len() / 2);
        // No click: neighbouring samples never jump more than a 440 Hz sine at 0.25 can.
        let max_step = s.chunks_exact(2).collect::<Vec<_>>().windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0f32, f32::max);
        assert!(max_step < 0.03, "{max_step}");
    }

    #[test]
    fn mono_mp3_uses_what_windows_can_encode() {
        assert_eq!(AudioFormat::Mp3.default_kbps(1), Some(128));
        assert_eq!(AudioFormat::Mp3.default_kbps(2), Some(320));
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 1, WavSamples::Int16, 0.3);
        let out = dir.path().join("a.mp3");
        save(&src, &out, &AudioEdit { gain_db: -1.0, ..Default::default() }, AudioFormat::Mp3, AudioOutput::default());
        let opts = ExportOptions { output: AudioOutput { bitrate_kbps: Some(320), ..Default::default() }, ..Default::default() };
        let e = export_with(&src, &dir.path().join("b.mp3"), &AudioEdit::default(), AudioFormat::Mp3, &opts, &AtomicBool::new(false), &|_| {});
        assert!(matches!(e, Err(TranscodeError::Failed(MediaError::Unsupported(m))) if m.contains("128")));
    }

    #[test]
    fn limit_keeps_loud_gain_below_the_ceiling() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 48_000, 2, WavSamples::Int16, 1.0);
        let out = dir.path().join("b.wav");
        // 0.25 × +18 dB is about 2.0: far over full scale.
        let edit = AudioEdit { gain_db: 18.0, limit: true, ..Default::default() };
        save(&src, &out, &edit, AudioFormat::Wav, AudioOutput { bits: Some(32), ..Default::default() });
        let (_, s) = decode::read_all(&out).unwrap();
        assert_eq!(s.len(), 48_000 * 2);
        let peak = s.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak <= limiter::CEILING && peak > 0.85, "{peak}");
        assert!(!edit.is_trim_only());
    }

    #[test]
    fn fade_out_uses_the_exact_length() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 1, WavSamples::Int16, 1.0);
        let a = analyze(&src, &AtomicBool::new(false), &no_progress).unwrap();
        // An analysis whose count differs from the header's wins (as for MF estimates).
        let opts = ExportOptions { analysis: Some(a), copy_tags: false, ..Default::default() };
        let out = dir.path().join("b.wav");
        export_with(&src, &out, &AudioEdit { fade_out: 0.3, ..Default::default() }, AudioFormat::Wav, &opts, &AtomicBool::new(false), &|_| {}).unwrap();
        let (_, s) = decode::read_all(&out).unwrap();
        assert!(s[s.len() - 1].abs() < 0.001);
        assert!(s[s.len() / 2].abs() > 0.0 || s[s.len() / 2 + 25].abs() > 0.01);
    }

    #[test]
    fn normalize_uses_the_kept_part_only() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        // Loud first second, quiet rest.
        let mut s = WavSink::create(&src, 44_100, 1, WavSamples::Int16, false).unwrap();
        let tone = |amp: f32, n: usize| (0..n).map(move |i| (i as f32 * 0.0627).sin() * amp);
        s.write(&tone(0.9, 44_100).chain(tone(0.05, 44_100 * 3)).collect::<Vec<_>>()).unwrap();
        Box::new(s).finish().unwrap();
        let a = analyze(&src, &AtomicBool::new(false), &no_progress).unwrap();
        let edit = AudioEdit { start: 1.0, normalize: true, ..Default::default() };
        let (g, m) = a.normalize_for(&edit);
        let (whole, _) = a.normalize_for(&AudioEdit { normalize: true, ..Default::default() });
        assert!(g > whole + 10.0, "{g} vs {whole}");
        let out = dir.path().join("b.wav");
        save(&src, &out, &edit, AudioFormat::Wav, AudioOutput::default());
        let b = analyze(&out, &AtomicBool::new(false), &no_progress).unwrap();
        let expect = m.loudness.unwrap() + g;
        assert!((b.loudness.unwrap() - expect).abs() < 0.3, "{:?} vs {expect}", b.loudness);
    }

    #[test]
    fn lossy_formats_write_playable_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 2, WavSamples::Int16, 1.0);
        for format in [AudioFormat::Mp3, AudioFormat::Aac, AudioFormat::Opus] {
            let out = dir.path().join(format!("b.{}", format.extension()));
            export(&src, &out, &AudioEdit { gain_db: -1.0, ..Default::default() }, format, &AtomicBool::new(false), &|_| {})
                .unwrap_or_else(|e| panic!("{format:?}: {e:?}"));
            let (info, s) = decode::read_all(&out).unwrap_or_else(|e| panic!("{format:?}: {e:?}"));
            let secs = s.len() as f64 / info.channels as f64 / info.sample_rate as f64;
            assert!((0.9..1.15).contains(&secs), "{format:?}: {secs} s");
        }
    }

    #[test]
    fn output_choices_change_bitrate_and_layout() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 2, WavSamples::Int16, 3.0);
        let small = dir.path().join("small.mp3");
        let big = dir.path().join("big.mp3");
        let edit = AudioEdit { gain_db: -1.0, ..Default::default() };
        save(&src, &small, &edit, AudioFormat::Mp3, AudioOutput { bitrate_kbps: Some(128), channels: Some(1), ..Default::default() });
        save(&src, &big, &edit, AudioFormat::Mp3, AudioOutput::default());
        let (a, b) = (std::fs::metadata(&small).unwrap().len(), std::fs::metadata(&big).unwrap().len());
        assert!(a * 2 < b, "{a} vs {b}");
        assert_eq!(decode::open(&small).unwrap().info().channels, 1);
        let wav = dir.path().join("x.wav");
        save(&src, &wav, &edit, AudioFormat::Wav, AudioOutput { bits: Some(24), sample_rate: Some(48_000), channels: Some(1), ..Default::default() });
        let i = decode::open(&wav).unwrap().info().clone();
        assert_eq!((i.sample_rate, i.bits, i.channels), (48_000, Some(24), 1));
    }

    #[test]
    fn analysis_has_waveform_and_loudness() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 44_100, 2, WavSamples::Int16, 1.0);
        let reports = std::sync::Mutex::new(Vec::new());
        let a = analyze(&src, &AtomicBool::new(false), &|f, p| reports.lock().unwrap().push((f, p.map(|p| p.len())))).unwrap();
        assert!((a.duration - 1.0).abs() < 0.001);
        assert_eq!(a.frames, 44_100);
        assert!(!a.peaks.is_empty() && a.peaks.len() <= WAVEFORM_BUCKETS);
        assert!((a.peak_db.unwrap() - 20.0 * 0.25f64.log10()).abs() < 0.1, "{:?}", a.peak_db);
        assert!(a.loudness.is_some_and(|l| (-20.0..-10.0).contains(&l)), "{:?}", a.loudness);
        let reports = reports.into_inner().unwrap();
        assert!(reports.len() > 3, "{reports:?}");
        assert_eq!(reports.last().unwrap().0, 1.0);
        // Partial waveforms grow.
        let sizes: Vec<usize> = reports.iter().filter_map(|r| r.1).collect();
        assert!(sizes.windows(2).all(|w| w[0] <= w[1]), "{sizes:?}");
    }

    #[test]
    fn silent_file_has_no_peak() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        let mut s = WavSink::create(&src, 44_100, 1, WavSamples::Int16, false).unwrap();
        s.write(&vec![0.0; 44_100]).unwrap();
        Box::new(s).finish().unwrap();
        let a = analyze(&src, &AtomicBool::new(false), &no_progress).unwrap();
        assert_eq!((a.peak_db, a.loudness), (None, None));
    }

    #[test]
    fn surround_wav_downmixes_by_its_layout() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("quad.wav");
        // Quad (FL FR BL BR) with sound only on the back left.
        let mut s = WavSink::create(&src, 48_000, 4, WavSamples::Int16, false).unwrap();
        s.set_layout(0x33);
        let frames: Vec<f32> = (0..48_000).flat_map(|i| [0.0, 0.0, (i as f32 * 0.05).sin() * 0.5, 0.0]).collect();
        s.write(&frames).unwrap();
        Box::new(s).finish().unwrap();
        assert_eq!(decode::open(&src).unwrap().info().layout, 0x33);
        let out = dir.path().join("stereo.wav");
        save(&src, &out, &AudioEdit::default(), AudioFormat::Wav, AudioOutput { channels: Some(2), ..Default::default() });
        let (_, st) = decode::read_all(&out).unwrap();
        let (l, r) = st.chunks_exact(2).fold((0f32, 0f32), |(l, r), f| (l.max(f[0].abs()), r.max(f[1].abs())));
        assert!(l > 0.1 && r < 0.001, "{l} {r}");
    }

    #[test]
    fn same_as_source_picks_a_writable_format() {
        let lossy = AudioInfo {
            sample_rate: 44_100,
            channels: 2,
            bits: None,
            lossless: false,
            codec: "mp3".into(),
            frames: None,
            frames_exact: false,
            layout: 3,
            bitrate_kbps: None,
            title: None,
            artist: None,
            album: None,
            tags: None,
        };
        let lossless = AudioInfo { lossless: true, bits: Some(16), codec: "alac".into(), ..lossy.clone() };
        assert_eq!(AudioFormat::same_as("mp3", &lossy), AudioFormat::Mp3);
        assert_eq!(AudioFormat::same_as("m4a", &lossy), AudioFormat::Aac);
        assert_eq!(AudioFormat::same_as("m4a", &lossless), AudioFormat::Flac);
        assert_eq!(AudioFormat::same_as("wma", &lossy), AudioFormat::Aac);
        assert_eq!(AudioFormat::same_as("aiff", &lossless), AudioFormat::Wav);
        assert_eq!(AudioFormat::same_as("ogg", &lossy), AudioFormat::Opus);
    }

    #[test]
    fn chained_ogg_is_read_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        sine_wav(&src, 48_000, 2, WavSamples::Int16, 1.0);
        let (one, two) = (dir.path().join("1.opus"), dir.path().join("2.opus"));
        let edit = AudioEdit { gain_db: -1.0, ..Default::default() };
        save(&src, &one, &edit, AudioFormat::Opus, AudioOutput::default());
        save(&src, &two, &edit, AudioFormat::Opus, AudioOutput::default());
        let chained = dir.path().join("chain.opus");
        let mut bytes = std::fs::read(&one).unwrap();
        bytes.extend(std::fs::read(&two).unwrap());
        std::fs::write(&chained, bytes).unwrap();
        let (info, s) = decode::read_all(&chained).unwrap();
        let secs = s.len() as f64 / 2.0 / info.sample_rate as f64;
        assert!((1.9..2.2).contains(&secs), "{secs} s");
        let mut r = decode::open(&chained).unwrap();
        let mut last = 0;
        while let Some(c) = r.next_chunk().unwrap() {
            assert!(c.start >= last, "time went back: {} < {last}", c.start);
            last = c.start;
        }
        assert!(last > 48_000, "{last}");
    }
}

#[cfg(test)]
mod real_files {
    use super::*;

    /// `LUMEN_AUDIO_SAMPLES=<folder> cargo test --lib reads_sample_audio -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a folder of sample audio files"]
    fn reads_sample_audio() {
        let dir = std::path::PathBuf::from(std::env::var("LUMEN_AUDIO_SAMPLES").expect("LUMEN_AUDIO_SAMPLES"));
        let out = tempfile::tempdir().unwrap();
        let mut entries: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        for src in entries {
            let name = src.file_name().unwrap().to_string_lossy().into_owned();
            let t = std::time::Instant::now();
            match analyze(&src, &AtomicBool::new(false), &|_, _| {}) {
                Ok(a) => {
                    let i = &a.info;
                    let target = out.path().join(format!("{name}.flac"));
                    let e = export(&src, &target, &AudioEdit { start: 0.5, end: Some(2.0), ..Default::default() }, AudioFormat::Flac, &AtomicBool::new(false), &|_| {});
                    println!(
                        "OK   {name:14} {:12} {}Hz {}ch bits={:?} lossless={} dur={:.2}s lufs={:?} peak={:?} in {:?}; trim->flac {:?}",
                        i.codec, i.sample_rate, i.channels, i.bits, i.lossless, a.duration, a.loudness.map(|l| (l * 10.0).round() / 10.0), a.peak_db, t.elapsed(), e.map(|_| "ok")
                    );
                }
                Err(e) => println!("FAIL {name:14} {e:?}"),
            }
        }
    }
}

