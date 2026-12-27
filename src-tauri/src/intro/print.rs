//! The sound two episodes have in common.
//!
//! Each short window of sound becomes 32 bits: whether the energy difference between neighbouring
//! pitch bands rises or falls from the window before (Haitsma and Kalker's fingerprint). The bits
//! survive another encoder and another volume. Two episodes are laid over each other at every
//! offset, and the stretch with the most bits in common is kept.

use realfft::RealFftPlanner;
use serde::Serialize;

/// The sound is compared as mono at this rate.
pub const RATE: u32 = 5512;
/// An intro is looked for in this much of the start of an episode.
pub const SEARCH_SECONDS: u32 = 600;
const WINDOW: usize = 2048;
const HOP: usize = 256;
const BANDS: usize = 33;
const LOW_HZ: f32 = 300.0;
const HIGH_HZ: f32 = 2000.0;
/// Quieter than this (RMS, full scale 1) is silence, which is alike everywhere and proves nothing.
const SILENCE: f32 = 0.001;
/// Bits of 32 that may differ in windows counted as alike; unrelated sound differs in 16.
const ALIKE: i32 = 11;
/// A stretch ends once it has lost this much of its score (about three seconds of other sound).
const GIVE_UP: i32 = 320;
const SHORTEST: f64 = 15.0;
/// Longer than this is not an intro but the same episode twice.
const LONGEST: f64 = 150.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}
impl Span {
    fn length(&self) -> f64 {
        self.end - self.start
    }
}

/// One entry per window; `None` where it is silent.
pub type Print = Vec<Option<u32>>;

pub fn fingerprint(samples: &[f32]) -> Print {
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let (mut input, mut output, mut scratch) = (fft.make_input_vec(), fft.make_output_vec(), fft.make_scratch_vec());
    let hann: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect();
    let edge = |b: usize| (LOW_HZ * (HIGH_HZ / LOW_HZ).powf(b as f32 / BANDS as f32) * WINDOW as f32 / RATE as f32).round() as usize;
    let mut before = [0f32; BANDS];
    let mut print = Print::new();
    for w in samples.windows(WINDOW).step_by(HOP) {
        for ((i, s), h) in input.iter_mut().zip(w).zip(&hann) {
            *i = s * h;
        }
        fft.process_with_scratch(&mut input, &mut output, &mut scratch).expect("buffers made by the plan");
        let mut now = [0f32; BANDS];
        for (b, e) in now.iter_mut().enumerate() {
            *e = output[edge(b)..edge(b + 1).max(edge(b) + 1)].iter().map(|c| c.norm_sqr()).sum();
        }
        let rms = (w.iter().map(|s| s * s).sum::<f32>() / WINDOW as f32).sqrt();
        let bits = (0..BANDS - 1).fold(0u32, |bits, b| bits << 1 | u32::from((now[b] - now[b + 1]) - (before[b] - before[b + 1]) > 0.0));
        print.push((rms >= SILENCE).then_some(bits));
        before = now;
    }
    print
}

fn seconds(windows: usize) -> f64 {
    windows as f64 * HOP as f64 / f64::from(RATE)
}

/// The stretch of `a` that is also in `b`, wherever it is there.
pub fn shared(a: &Print, b: &Print) -> Option<Span> {
    let mut best = (0i32, 0usize, 0usize);
    for shift in -(b.len() as isize) + 1..a.len() as isize {
        let (from_a, from_b) = (shift.max(0) as usize, (-shift).max(0) as usize);
        let (mut score, mut top, mut start) = (0i32, 0i32, 0usize);
        for (i, (x, y)) in a[from_a..].iter().zip(&b[from_b..]).enumerate() {
            let differ = match (x, y) {
                (Some(x), Some(y)) => (x ^ y).count_ones() as i32,
                _ => 16,
            };
            score += ALIKE - differ;
            if score <= 0 || score < top - GIVE_UP {
                (score, top, start) = (0, 0, i + 1);
            } else if score > top {
                top = score;
                if top > best.0 {
                    best = (top, from_a + start, from_a + i + 1);
                }
            }
        }
    }
    let span = Span { start: seconds(best.1), end: seconds(best.2) + (WINDOW - HOP) as f64 / f64::from(RATE) };
    (SHORTEST..=LONGEST).contains(&span.length()).then_some(span)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Made-up music: chords of random notes, the same for the same `seed`.
    pub fn music(seed: u64, seconds: f64) -> Vec<f32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u32 << 24) as f32
        };
        let total = (seconds * f64::from(RATE)) as usize;
        let mut out = Vec::with_capacity(total);
        while out.len() < total {
            let n = (RATE as f32 * (0.15 + 0.25 * random())) as usize;
            let notes: [f32; 4] = std::array::from_fn(|_| 150.0 + 2300.0 * random());
            for i in 0..n {
                let t = i as f32 / RATE as f32;
                let chord: f32 = notes.iter().map(|f| (std::f32::consts::TAU * f * t).sin()).sum();
                out.push(chord / 8.0 * (-3.0 * i as f32 / n as f32).exp() + 0.01 * (random() - 0.5));
            }
        }
        out.truncate(total);
        out
    }
    fn near(span: Option<Span>, start: f64, end: f64) {
        let s = span.expect("an intro");
        assert!((s.start - start).abs() < 0.5 && (s.end - end).abs() < 0.5, "{s:?}, wanted {start} to {end}");
    }

    #[test]
    fn finds_the_shared_stretch_wherever_it_starts_and_at_another_volume() {
        let intro = music(1, 20.0);
        let one = fingerprint(&[music(11, 6.3), intro.clone(), music(12, 10.0)].concat());
        let quiet: Vec<f32> = [music(21, 9.71), intro, music(22, 5.0)].concat().iter().map(|s| s * 0.3).collect();
        let two = fingerprint(&quiet);
        near(shared(&one, &two), 6.3, 26.3);
        near(shared(&two, &one), 9.71, 29.71);
    }

    #[test]
    fn silence_short_jingles_and_the_same_episode_twice_are_no_intro() {
        let silence = vec![0f32; 18 * RATE as usize];
        let (a, b) = ([silence.clone(), music(31, 10.0)].concat(), [silence, music(32, 10.0)].concat());
        assert_eq!(shared(&fingerprint(&a), &fingerprint(&b)), None);
        let jingle = music(2, 8.0);
        let (a, b) = ([jingle.clone(), music(41, 10.0)].concat(), [music(42, 10.0), jingle].concat());
        assert_eq!(shared(&fingerprint(&a), &fingerprint(&b)), None);
        let whole = fingerprint(&music(51, 155.0));
        assert_eq!(shared(&whole, &whole), None);
    }

    #[test]
    fn too_little_sound_has_no_print() {
        assert!(fingerprint(&[]).is_empty());
        assert_eq!(shared(&fingerprint(&[]), &fingerprint(&music(1, 20.0))), None);
    }
}
