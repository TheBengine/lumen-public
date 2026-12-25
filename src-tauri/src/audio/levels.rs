//! What the analysis of a sound keeps in Rust (never sent to the app in full): loudness energy,
//! sample and true peak per 100 ms, and the lowest/highest sample per 512 frames. From these any
//! part of the sound is measured in microseconds (Normalize for a trimmed part, peaks for a zoomed
//! waveform, silence at the edges) without decoding again.

use crate::error::MediaError;

/// Frames per waveform block.
pub const BLOCK: usize = 512;
/// BS.1770 gating: blocks of 400 ms (4 segments of 100 ms), absolute gate -70 LUFS, relative -10 LU.
const GATE_SEGMENTS: usize = 4;
const ABSOLUTE_GATE: f64 = -70.0;
const RELATIVE_GATE: f64 = -10.0;
/// Peaks below this are digital silence (-150 dBFS).
pub const SILENCE: f64 = 3.162_277_7e-8;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Levels {
    pub rate: u32,
    /// Decoded frames (exact).
    pub frames: u64,
    /// Frames per segment: 100 ms, rounded as libebur128 does.
    pub seg: u32,
    /// Mean-square (K-weighted, channel-weighted) energy of the 400 ms ending with each segment.
    pub energy: Vec<f32>,
    /// Highest sample per segment (linear).
    pub sample_peak: Vec<f32>,
    /// Highest true (4x oversampled) peak per segment (linear).
    pub true_peak: Vec<f32>,
    /// Lowest and highest sample over all channels per [`BLOCK`] frames, scaled to i16.
    pub blocks: Vec<[i16; 2]>,
}

/// Loudness and peaks of a part of a sound.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RangeLevels {
    /// Integrated loudness, LUFS; `None` for silence or less than 400 ms.
    pub loudness: Option<f64>,
    /// dBFS; `None` for digital silence.
    pub peak_db: Option<f64>,
    pub true_peak_db: Option<f64>,
}

pub fn db(linear: f64) -> Option<f64> {
    (linear > SILENCE).then(|| 20.0 * linear.log10())
}

fn energy_to_lufs(e: f64) -> f64 {
    10.0 * e.log10() - 0.691
}

/// Integrated loudness over gating-block energies (BS.1770-4).
pub fn gated_loudness(energies: impl Iterator<Item = f64>) -> Option<f64> {
    let blocks: Vec<f64> = energies.filter(|&e| e > 0.0 && energy_to_lufs(e) > ABSOLUTE_GATE).collect();
    if blocks.is_empty() {
        return None;
    }
    let relative = energy_to_lufs(blocks.iter().sum::<f64>() / blocks.len() as f64) + RELATIVE_GATE;
    let kept: Vec<f64> = blocks.into_iter().filter(|&e| energy_to_lufs(e) >= relative).collect();
    (!kept.is_empty()).then(|| energy_to_lufs(kept.iter().sum::<f64>() / kept.len() as f64))
}

fn quantize(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

impl Levels {
    pub fn duration(&self) -> f64 {
        self.frames as f64 / self.rate.max(1) as f64
    }

    fn frame_at(&self, seconds: f64) -> u64 {
        ((seconds.max(0.0) * self.rate as f64).round() as u64).min(self.frames)
    }

    /// Loudness and peaks of the parts `ranges` (seconds; `end` past the sound means its end).
    /// Several parts are measured as if joined (cuts).
    pub fn measure(&self, ranges: &[(f64, f64)]) -> RangeLevels {
        let seg = self.seg.max(1) as u64;
        let n = self.energy.len();
        let mut energies = Vec::new();
        let (mut sp, mut tp) = (0f32, 0f32);
        for &(a, b) in ranges {
            let (fa, fb) = (self.frame_at(a), self.frame_at(b));
            if fb <= fa {
                continue;
            }
            // Gating blocks wholly inside [fa, fb): the one ending with segment `e` covers
            // segments e-3 ..= e.
            let first = fa.div_ceil(seg) as usize + GATE_SEGMENTS - 1;
            let end = ((fb / seg) as usize).min(n);
            for e in first..end {
                energies.push(self.energy[e] as f64);
            }
            let (pa, pb) = ((fa / seg) as usize, (fb.div_ceil(seg) as usize).min(n));
            for i in pa..pb {
                sp = sp.max(self.sample_peak[i]);
                tp = tp.max(self.true_peak[i]);
            }
        }
        RangeLevels { loudness: gated_loudness(energies.into_iter()), peak_db: db(sp as f64), true_peak_db: db(tp as f64) }
    }

    pub fn whole(&self) -> RangeLevels {
        self.measure(&[(0.0, self.duration())])
    }

    /// `columns` [low, high] pairs over `[start, end)` seconds, from the 512-frame blocks.
    pub fn peaks(&self, start: f64, end: f64, columns: usize) -> Vec<[f32; 2]> {
        let n = self.blocks.len();
        let columns = columns.clamp(1, 20_000);
        let (a, b) = (self.frame_at(start) as f64 / BLOCK as f64, self.frame_at(end) as f64 / BLOCK as f64);
        let span = (b - a).max(0.0);
        (0..columns)
            .map(|i| {
                let from = (a + span * i as f64 / columns as f64).floor() as usize;
                let to = ((a + span * (i + 1) as f64 / columns as f64).ceil() as usize).max(from + 1).min(n);
                if from >= n {
                    return [0.0, 0.0];
                }
                let (lo, hi) = self.blocks[from..to].iter().fold((0i16, 0i16), |(lo, hi), p| (lo.min(p[0]), hi.max(p[1])));
                [lo as f32 / 32767.0, hi as f32 / 32767.0]
            })
            .collect()
    }

    /// The sounding part: from the first to the last block louder than `threshold_db`, widened by
    /// `pad` seconds. `None` when every block is below it.
    pub fn sound_bounds(&self, threshold_db: f64, pad: f64) -> Option<(f64, f64)> {
        let limit = (10f64.powf(threshold_db / 20.0) * 32767.0) as i32;
        let loud = |p: &[i16; 2]| (p[0] as i32).abs().max((p[1] as i32).abs()) > limit;
        let first = self.blocks.iter().position(loud)?;
        let last = self.blocks.iter().rposition(loud)?;
        let rate = self.rate.max(1) as f64;
        let start = ((first * BLOCK) as f64 / rate - pad).max(0.0);
        let end = (((last + 1) * BLOCK) as f64 / rate + pad).min(self.duration());
        Some((start, end))
    }

    // ------------------------------------------------------------ storage

    const MAGIC: &'static [u8; 4] = b"LWF1";

    /// A compact little-endian file: header, three f32 series per segment, i16 pairs per block.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(28 + self.energy.len() * 12 + self.blocks.len() * 4);
        out.extend_from_slice(Self::MAGIC);
        out.extend_from_slice(&self.rate.to_le_bytes());
        out.extend_from_slice(&self.frames.to_le_bytes());
        out.extend_from_slice(&self.seg.to_le_bytes());
        out.extend_from_slice(&(self.energy.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.blocks.len() as u32).to_le_bytes());
        for series in [&self.energy, &self.sample_peak, &self.true_peak] {
            for v in series.iter() {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for b in &self.blocks {
            out.extend_from_slice(&b[0].to_le_bytes());
            out.extend_from_slice(&b[1].to_le_bytes());
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Levels, MediaError> {
        let bad = || MediaError::Decode("waveform cache: damaged file".into());
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8], MediaError> {
            let s = bytes.get(at..at + n).ok_or_else(bad)?;
            at += n;
            Ok(s)
        };
        if take(4)? != Self::MAGIC {
            return Err(bad());
        }
        let u32_ = |s: &[u8]| u32::from_le_bytes(s.try_into().unwrap_or([0; 4]));
        let rate = u32_(take(4)?);
        let frames = u64::from_le_bytes(take(8)?.try_into().map_err(|_| bad())?);
        let seg = u32_(take(4)?);
        let segments = u32_(take(4)?) as usize;
        let blocks = u32_(take(4)?) as usize;
        if rate == 0 || seg == 0 || segments > 50_000_000 || blocks > 500_000_000 {
            return Err(bad());
        }
        let mut series = |n: usize| -> Result<Vec<f32>, MediaError> {
            Ok(take(n * 4)?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
        };
        let energy = series(segments)?;
        let sample_peak = series(segments)?;
        let true_peak = series(segments)?;
        let raw = take(blocks * 4)?;
        let blocks = raw.chunks_exact(4).map(|c| [i16::from_le_bytes([c[0], c[1]]), i16::from_le_bytes([c[2], c[3]])]).collect();
        Ok(Levels { rate, frames, seg, energy, sample_peak, true_peak, blocks })
    }

    /// Bytes this takes in memory (for the cache's budget).
    pub fn weight(&self) -> usize {
        self.energy.len() * 12 + self.blocks.len() * 4 + 64
    }
}

/// Builds [`Levels`] from decoded frames.
pub struct LevelMeter {
    ebu: ebur128::EbuR128,
    channels: usize,
    levels: Levels,
    in_seg: usize,
    seg_sample_peak: f32,
    seg_true_peak: f32,
    block: [f32; 2],
    in_block: usize,
}

fn loudness_error(e: impl std::fmt::Debug) -> MediaError {
    MediaError::Decode(format!("loudness: {e:?}"))
}

/// BS.1770 channel roles from speaker positions (WAVEFORMATEXTENSIBLE bits); LFE is not counted.
fn channel_roles(speakers: &[u32]) -> Vec<ebur128::Channel> {
    use ebur128::Channel;
    speakers
        .iter()
        .map(|&s| match s {
            0x1 => Channel::Left,
            0x2 => Channel::Right,
            0x8 => Channel::Unused,
            0x10 | 0x200 => Channel::LeftSurround,
            0x20 | 0x400 => Channel::RightSurround,
            _ => Channel::Center,
        })
        .collect()
}

impl LevelMeter {
    pub fn new(rate: u32, speakers: &[u32]) -> Result<LevelMeter, MediaError> {
        let channels = speakers.len();
        let mode = ebur128::Mode::M | ebur128::Mode::SAMPLE_PEAK | ebur128::Mode::TRUE_PEAK;
        let mut ebu = ebur128::EbuR128::new(channels as u32, rate, mode).map_err(loudness_error)?;
        if channels > 2 {
            ebu.set_channel_map(&channel_roles(speakers)).map_err(loudness_error)?;
        }
        Ok(LevelMeter {
            ebu,
            channels,
            levels: Levels { rate, seg: ((rate + 5) / 10).max(1), ..Default::default() },
            in_seg: 0,
            seg_sample_peak: 0.0,
            seg_true_peak: 0.0,
            block: [0.0, 0.0],
            in_block: 0,
        })
    }

    fn end_segment(&mut self) -> Result<(), MediaError> {
        let lufs = self.ebu.loudness_momentary().map_err(loudness_error)?;
        let energy = if lufs.is_finite() { 10f64.powf((lufs + 0.691) / 10.0) } else { 0.0 };
        self.levels.energy.push(energy as f32);
        self.levels.sample_peak.push(self.seg_sample_peak);
        self.levels.true_peak.push(self.seg_true_peak);
        self.seg_sample_peak = 0.0;
        self.seg_true_peak = 0.0;
        self.in_seg = 0;
        Ok(())
    }

    /// Interleaved frames, in order.
    pub fn add(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        let ch = self.channels;
        let seg = self.levels.seg as usize;
        let mut rest = samples;
        while !rest.is_empty() {
            let take = ((seg - self.in_seg) * ch).min(rest.len());
            let part = &rest[..take];
            self.ebu.add_frames_f32(part).map_err(loudness_error)?;
            for c in 0..ch as u32 {
                self.seg_sample_peak = self.seg_sample_peak.max(self.ebu.prev_sample_peak(c).map_err(loudness_error)? as f32);
                self.seg_true_peak = self.seg_true_peak.max(self.ebu.prev_true_peak(c).map_err(loudness_error)? as f32);
            }
            for frame in part.chunks_exact(ch) {
                for &x in frame {
                    self.block[0] = self.block[0].min(x);
                    self.block[1] = self.block[1].max(x);
                }
                self.in_block += 1;
                if self.in_block == BLOCK {
                    self.levels.blocks.push([quantize(self.block[0]), quantize(self.block[1])]);
                    self.block = [0.0, 0.0];
                    self.in_block = 0;
                }
            }
            let frames = take / ch;
            self.in_seg += frames;
            self.levels.frames += frames as u64;
            if self.in_seg == seg {
                self.end_segment()?;
            }
            rest = &rest[take..];
        }
        Ok(())
    }

    /// The waveform so far.
    pub fn blocks(&self) -> &[[i16; 2]] {
        &self.levels.blocks
    }

    pub fn frames(&self) -> u64 {
        self.levels.frames
    }

    pub fn finish(mut self) -> Result<Levels, MediaError> {
        if self.in_seg > 0 {
            self.end_segment()?;
        }
        if self.in_block > 0 {
            self.levels.blocks.push([quantize(self.block[0]), quantize(self.block[1])]);
        }
        Ok(self.levels)
    }
}

/// Folds blocks into `buckets` [low, high] pairs (the waveform the app gets).
pub fn fold(blocks: &[[i16; 2]], buckets: usize) -> Vec<[f32; 2]> {
    let n = blocks.len();
    let buckets = buckets.min(n).max(1);
    (0..buckets)
        .map(|i| {
            let a = (i * n / buckets).min(n.saturating_sub(1));
            let b = ((i + 1) * n / buckets).max(a + 1).min(n);
            if n == 0 {
                return [0.0, 0.0];
            }
            let (lo, hi) = blocks[a..b].iter().fold((0i16, 0i16), |(lo, hi), p| (lo.min(p[0]), hi.max(p[1])));
            [lo as f32 / 32767.0, hi as f32 / 32767.0]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, seconds: f64, amp: f32) -> Vec<f32> {
        (0..(rate as f64 * seconds) as usize)
            .flat_map(|i| {
                let x = (i as f32 * 1000.0 * std::f32::consts::TAU / rate as f32).sin() * amp;
                [x, x]
            })
            .collect()
    }

    fn levels_of(samples: &[f32], rate: u32) -> Levels {
        let mut m = LevelMeter::new(rate, &[1, 2]).unwrap();
        for c in samples.chunks(2 * 1777) {
            m.add(c).unwrap();
        }
        m.finish().unwrap()
    }

    #[test]
    fn whole_file_loudness_matches_ebur128() {
        let rate = 48_000;
        let mut s = sine(rate, 3.0, 0.5);
        s.extend(sine(rate, 2.0, 0.05));
        let levels = levels_of(&s, rate);
        let mut reference = ebur128::EbuR128::new(2, rate, ebur128::Mode::I | ebur128::Mode::TRUE_PEAK).unwrap();
        reference.add_frames_f32(&s).unwrap();
        let want = reference.loudness_global().unwrap();
        let got = levels.whole();
        assert!((got.loudness.unwrap() - want).abs() < 0.05, "{got:?} vs {want}");
        assert!((got.peak_db.unwrap() - 20.0 * 0.5f64.log10()).abs() < 0.01);
        assert!(got.true_peak_db.unwrap() >= got.peak_db.unwrap() - 0.01);
        assert_eq!(levels.frames, rate as u64 * 5);
    }

    #[test]
    fn a_part_is_measured_alone() {
        let rate = 44_100;
        let mut s = sine(rate, 2.0, 0.9);
        s.extend(sine(rate, 4.0, 0.1));
        let levels = levels_of(&s, rate);
        let quiet = levels.measure(&[(2.0, 6.0)]);
        let loud = levels.measure(&[(0.0, 2.0)]);
        assert!(loud.loudness.unwrap() - quiet.loudness.unwrap() > 18.0, "{loud:?} {quiet:?}");
        assert!((quiet.peak_db.unwrap() - 20.0 * 0.1f64.log10()).abs() < 0.2, "{quiet:?}");
        // Too short to measure loudness.
        assert_eq!(levels.measure(&[(1.0, 1.2)]).loudness, None);
        // Joined parts.
        let both = levels.measure(&[(0.0, 1.0), (3.0, 4.0)]);
        assert!(both.loudness.unwrap() < loud.loudness.unwrap() && both.loudness.unwrap() > quiet.loudness.unwrap());
    }

    #[test]
    fn silence_has_no_peak_or_loudness() {
        let levels = levels_of(&vec![0.0; 44_100 * 2], 44_100);
        assert_eq!(levels.whole(), RangeLevels { loudness: None, peak_db: None, true_peak_db: None });
        assert_eq!(levels.sound_bounds(-50.0, 0.1), None);
    }

    #[test]
    fn sound_bounds_find_the_sounding_part() {
        let rate = 44_100;
        let mut s = vec![0.0; rate as usize * 2];
        s.extend(sine(rate, 1.0, 0.5));
        s.extend(vec![0.0; rate as usize * 2 * 3]);
        let levels = levels_of(&s, rate);
        let (a, b) = levels.sound_bounds(-50.0, 0.1).unwrap();
        assert!((a - 0.9).abs() < 0.02, "{a}");
        assert!((b - 2.1).abs() < 0.02, "{b}");
    }

    #[test]
    fn peaks_of_a_range_and_storage_round_trip() {
        let rate = 44_100;
        let mut s = sine(rate, 1.0, 0.25);
        s.extend(sine(rate, 1.0, 0.75));
        let levels = levels_of(&s, rate);
        let p = levels.peaks(1.0, 2.0, 100);
        assert_eq!(p.len(), 100);
        assert!(p.iter().all(|c| c[1] > 0.7 && c[1] < 0.76), "{:?}", &p[..3]);
        let back = Levels::from_bytes(&levels.to_bytes()).unwrap();
        assert_eq!(back, levels);
        assert!(Levels::from_bytes(b"LWF1xx").is_err());
        assert_eq!(fold(&levels.blocks, 2).len(), 2);
    }
}
