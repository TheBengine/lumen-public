//! A sound's spectrogram: how loud each frequency is over time, as a picture (log frequency from
//! 20 Hz up, loud = light), and the highest frequency the sound really reaches. A "lossless" file
//! made from an MP3 stops sharply near 16 kHz; an upsampled one at the old rate's half.
//!
//! The whole file is decoded once per file version (4096-point Hann FFTs, mixed to mono), folded
//! into `COLS` × `ROWS` levels and kept in memory; pictures of any size are drawn from that.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use lru::LruCache;
use realfft::RealFftPlanner;
use serde::Serialize;

use super::decode;
use crate::commands::lock;
use crate::error::MediaError;

const N: usize = 4096;
pub const COLS: usize = 800;
pub const ROWS: usize = 256;
pub const MIN_HZ: f64 = 20.0;
/// Levels shown, dB below a full-scale sine in one FFT bin.
const FLOOR_DB: f64 = -120.0;
const TOP_DB: f64 = -20.0;
/// A frequency counts as reached while its average stays within this of the loudest one.
const CUTOFF_RANGE_DB: f64 = 70.0;
const CACHE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumInfo {
    /// The highest frequency with real sound in it; `None` for silence.
    pub cutoff_hz: Option<f64>,
    /// Half the sample rate: the top of the picture.
    pub top_hz: f64,
    pub bottom_hz: f64,
}

pub struct Spectrum {
    /// `ROWS` × `COLS` levels 0–255, row 0 at the top (the highest frequency).
    pub levels: Vec<u8>,
    pub info: SpectrumInfo,
}

/// The frequency at the middle of picture row `row` (0 = top) of `rows`.
pub fn row_hz(row: usize, rows: usize, top_hz: f64) -> f64 {
    let f = 1.0 - (row as f64 + 0.5) / rows as f64;
    MIN_HZ * (top_hz / MIN_HZ).powf(f)
}

/// Averaged powers per column while the sound is read; pairs are merged when it gets long, so any
/// length fits in `2 * COLS` columns or fewer.
struct Columns {
    cols: Vec<(Vec<f64>, u32)>,
    /// FFT windows per column now.
    per: u32,
    open: Option<(Vec<f64>, u32)>,
}

impl Columns {
    fn add(&mut self, rows: &[f64]) {
        let (sum, n) = self.open.get_or_insert_with(|| (vec![0.0; ROWS], 0));
        sum.iter_mut().zip(rows).for_each(|(s, r)| *s += r);
        *n += 1;
        if *n >= self.per {
            if let Some(full) = self.open.take() {
                self.cols.push(full);
            }
            if self.cols.len() >= 4 * COLS {
                let merged = self.cols.chunks(2).map(|p| {
                    let mut s = p[0].0.clone();
                    let mut n = p[0].1;
                    if let Some(b) = p.get(1) {
                        s.iter_mut().zip(&b.0).for_each(|(x, y)| *x += y);
                        n += b.1;
                    }
                    (s, n)
                });
                self.cols = merged.collect();
                self.per *= 2;
            }
        }
    }

    /// Exactly `COLS` columns of mean power (empty ones repeat their neighbour).
    fn finish(mut self) -> Vec<Vec<f64>> {
        if let Some(open) = self.open.take() {
            self.cols.push(open);
        }
        let n = self.cols.len();
        (0..COLS)
            .map(|c| {
                if n == 0 {
                    return vec![0.0; ROWS];
                }
                let a = c * n / COLS;
                let b = ((c + 1) * n / COLS).max(a + 1).min(n);
                let mut sum = vec![0.0; ROWS];
                let mut count = 0u32;
                for (s, k) in &self.cols[a..b] {
                    sum.iter_mut().zip(s).for_each(|(x, y)| *x += y);
                    count += k;
                }
                sum.iter_mut().for_each(|x| *x /= count.max(1) as f64);
                sum
            })
            .collect()
    }
}

/// Decodes `path` and measures its spectrum. `cancel` stops it.
pub fn compute(path: &Path, cancel: &AtomicBool) -> Result<Spectrum, MediaError> {
    let mut reader = decode::open(path)?;
    let info = reader.info().clone();
    let ch = info.channels as usize;
    let rate = info.sample_rate as f64;
    let top_hz = rate / 2.0;
    let bins = N / 2 + 1;
    // Which FFT bins each picture row covers (at least one).
    let bin_of = |hz: f64| ((hz / rate * N as f64).round() as usize).min(bins - 1);
    let ranges: Vec<(usize, usize)> = (0..ROWS)
        .map(|r| {
            let hi = MIN_HZ * (top_hz / MIN_HZ).powf(1.0 - r as f64 / ROWS as f64);
            let lo = MIN_HZ * (top_hz / MIN_HZ).powf(1.0 - (r + 1) as f64 / ROWS as f64);
            let (a, b) = (bin_of(lo), bin_of(hi));
            (a.min(b), b.max(a) + 1)
        })
        .collect();
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
    let (mut input, mut output) = (fft.make_input_vec(), fft.make_output_vec());
    let mut scratch = fft.make_scratch_vec();
    // Long sounds skip windows (every one is still decoded): about 8 per column at most.
    let hop = info.frames.map_or(N / 2, |f| ((f as usize) / (COLS * 8)).max(N / 2));
    let mut mono: Vec<f32> = Vec::with_capacity(2 * N);
    // Where the next window starts in `mono` (past its end while windows are skipped).
    let mut next = 0usize;
    let mut bin_power = vec![0f64; bins];
    let mut windows = 0u64;
    let mut cols = Columns { cols: Vec::new(), per: 1, open: None };
    let mut rows = vec![0f64; ROWS];
    // A full-scale sine through the Hann window peaks at N / 4.
    let reference = (N as f64 / 4.0).powi(2);
    while let Some(chunk) = reader.next_chunk()? {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Io("cancelled".into()));
        }
        mono.extend(chunk.samples.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
        while next + N <= mono.len() {
            for ((x, s), w) in input.iter_mut().zip(&mono[next..next + N]).zip(&window) {
                *x = s * w;
            }
            fft.process_with_scratch(&mut input, &mut output, &mut scratch).map_err(|e| MediaError::Decode(format!("spectrum: {e}")))?;
            let power: Vec<f64> = output.iter().map(|c| (c.norm_sqr() as f64) / reference).collect();
            bin_power.iter_mut().zip(&power).for_each(|(a, p)| *a += p);
            for (r, &(a, b)) in rows.iter_mut().zip(&ranges) {
                *r = power[a..b.min(bins)].iter().cloned().fold(0.0, f64::max);
            }
            cols.add(&rows);
            windows += 1;
            next += hop;
        }
        let used = next.min(mono.len());
        mono.drain(..used);
        next -= used;
    }
    let to_level = |p: f64| {
        let db = if p > 0.0 { 10.0 * p.log10() } else { FLOOR_DB };
        (((db - FLOOR_DB) / (TOP_DB - FLOOR_DB)).clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let columns = cols.finish();
    let mut levels = vec![0u8; ROWS * COLS];
    for (c, col) in columns.iter().enumerate() {
        for (r, p) in col.iter().enumerate() {
            levels[r * COLS + c] = to_level(*p);
        }
    }
    Ok(Spectrum { levels, info: SpectrumInfo { cutoff_hz: cutoff(&bin_power, windows, rate), top_hz, bottom_hz: MIN_HZ } })
}

/// The highest frequency whose average power (over about 340 Hz, so a lone spur does not count) is
/// within `CUTOFF_RANGE_DB` of the loudest band's.
fn cutoff(bin_power: &[f64], windows: u64, rate: f64) -> Option<f64> {
    if windows == 0 {
        return None;
    }
    const SMOOTH: usize = 32;
    let n = bin_power.len();
    let mut sums = vec![0f64; n + 1];
    for (i, p) in bin_power.iter().enumerate() {
        sums[i + 1] = sums[i] + p;
    }
    let smooth: Vec<f64> = (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(SMOOTH / 2), (i + SMOOTH / 2).min(n));
            (sums[b] - sums[a]) / (b - a) as f64
        })
        .collect();
    // Below 20 Hz (rumble, DC) does not count as the loudest.
    let first = ((MIN_HZ / rate * N as f64).ceil() as usize).max(1);
    let loudest = smooth.iter().skip(first).cloned().fold(0.0, f64::max);
    if loudest <= 1e-12 * windows as f64 {
        return None;
    }
    let floor = loudest * 10f64.powf(-CUTOFF_RANGE_DB / 10.0);
    let top = smooth.iter().rposition(|&p| p >= floor)?;
    Some(top as f64 * rate / N as f64)
}

/// A picture of `levels` at `w` × `h` (nearest level per pixel), dark to light in the app's colours.
pub fn render_png(levels: &[u8], w: u32, h: u32) -> Result<Vec<u8>, MediaError> {
    const BG: [f32; 3] = [14.0, 14.0, 15.0];
    const FG: [f32; 3] = [236.0, 236.0, 240.0];
    let (w, h) = (w.clamp(16, 4096), h.clamp(16, 2048));
    let mut img = image::RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let c = (x as usize * COLS / w as usize).min(COLS - 1);
        let r = (y as usize * ROWS / h as usize).min(ROWS - 1);
        // A gentle curve, so quiet detail stays visible.
        let v = (levels[r * COLS + c] as f32 / 255.0).powf(1.4);
        *px = image::Rgb([0, 1, 2].map(|i| (BG[i] + (FG[i] - BG[i]) * v).round() as u8));
    }
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| MediaError::Decode(format!("spectrum picture: {e}")))?;
    Ok(out)
}

type Key = (PathBuf, u64, i64);

fn cache() -> &'static Mutex<LruCache<Key, Arc<Spectrum>>> {
    static CELL: OnceLock<Mutex<LruCache<Key, Arc<Spectrum>>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(CACHE).unwrap_or(NonZeroUsize::MIN))))
}

/// The one spectrum being measured: a request for another sound stops it.
static RUNNING: Mutex<Option<(Key, Arc<AtomicBool>)>> = Mutex::new(None);

/// The spectrum of `path`, measured once per file version.
pub fn spectrum(path: &Path) -> Result<Arc<Spectrum>, MediaError> {
    let md = std::fs::metadata(path)?;
    let key: Key = (path.to_path_buf(), md.len(), crate::scan::modified_ms(&md));
    if let Some(hit) = lock(cache()).get(&key) {
        return Ok(hit.clone());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    if let Some((older, stop)) = lock(&RUNNING).replace((key.clone(), cancel.clone())) {
        if older != key {
            stop.store(true, Ordering::Relaxed);
        }
    }
    let result = compute(path, &cancel).map(Arc::new);
    {
        let mut running = lock(&RUNNING);
        if running.as_ref().is_some_and(|(_, c)| Arc::ptr_eq(c, &cancel)) {
            *running = None;
        }
    }
    let s = result?;
    lock(cache()).put(key, s.clone());
    Ok(s)
}

/// `?w=&h=` of a spectrum request.
pub fn parse_size(query: Option<&str>) -> (u32, u32) {
    let get = |k: &str| query.and_then(|q| q.split('&').filter_map(|kv| kv.split_once('=')).find(|(a, _)| *a == k).and_then(|(_, v)| v.parse::<u32>().ok()));
    (get("w").unwrap_or(COLS as u32).clamp(16, 4096), get("h").unwrap_or(ROWS as u32).clamp(16, 2048))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::encode::{Sink, WavSamples, WavSink};

    fn tone_wav(path: &Path, rate: u32, seconds: f64, hz: &[f32]) {
        let mut s = WavSink::create(path, rate, 2, WavSamples::Int16, false).unwrap();
        let n = (rate as f64 * seconds) as usize;
        let samples: Vec<f32> = (0..n)
            .flat_map(|i| {
                // In f64 (an f32 phase this large smears every tone into noise), with Schroeder
                // phases so the tones never line up into a clipping peak.
                let t = i as f64 / rate as f64;
                let k_all = hz.len() as f64;
                let amp = 0.2 / k_all.sqrt();
                let phase = |k: usize| std::f64::consts::PI * (k * k) as f64 / k_all;
                let x = hz.iter().enumerate().map(|(k, &f)| (t * f as f64 * std::f64::consts::TAU + phase(k)).sin() * amp).sum::<f64>() as f32;
                [x, x]
            })
            .collect();
        s.write(&samples).unwrap();
        Box::new(s).finish().unwrap();
    }

    #[test]
    fn finds_the_highest_frequency_and_draws_it() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("a.wav");
        // Broadband sound up to 15 kHz (as a lossless copy of an MP3 has), plus a 5 kHz tone.
        let mut hz: Vec<f32> = (0..300).map(|i| 100.0 + i as f32 * 49.7).collect();
        hz.push(5_000.0);
        tone_wav(&wav, 44_100, 2.0, &hz);
        let s = compute(&wav, &AtomicBool::new(false)).unwrap();
        let cut = s.info.cutoff_hz.unwrap();
        assert!((14_800.0..15_400.0).contains(&cut), "{cut}");
        assert_eq!(s.info.top_hz, 22_050.0);
        // Rows with sound are light, rows above the cutoff dark.
        let row_near = |hz: f64| (0..ROWS).min_by(|&a, &b| (row_hz(a, ROWS, 22_050.0) - hz).abs().total_cmp(&(row_hz(b, ROWS, 22_050.0) - hz).abs())).unwrap();
        let level = |row: usize| s.levels[row * COLS + COLS / 2];
        assert!(level(row_near(5_000.0)) > 150, "{}", level(row_near(5_000.0)));
        assert!(level(row_near(19_000.0)) < 60, "{}", level(row_near(19_000.0)));
        let png = render_png(&s.levels, 300, 120).unwrap();
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (300, 120));
    }

    #[test]
    fn silence_has_no_cutoff_and_long_sounds_fit() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("s.wav");
        tone_wav(&wav, 8_000, 1.0, &[]);
        assert_eq!(compute(&wav, &AtomicBool::new(false)).unwrap().info.cutoff_hz, None);
        let mut c = Columns { cols: Vec::new(), per: 1, open: None };
        for i in 0..20_000 {
            c.add(&vec![i as f64; ROWS]);
        }
        assert!(c.cols.len() < 4 * COLS);
        let cols = c.finish();
        assert_eq!(cols.len(), COLS);
        // Columns stay in time order.
        assert!(cols[0][0] < cols[COLS - 1][0]);
    }

    #[test]
    fn rows_run_from_high_to_low() {
        assert!(row_hz(0, 100, 22_050.0) > 20_000.0);
        assert!(row_hz(99, 100, 22_050.0) < 22.0);
        assert_eq!(parse_size(Some("w=300&h=99999")), (300, 2048));
        assert_eq!(parse_size(None), (COLS as u32, ROWS as u32));
    }
}
