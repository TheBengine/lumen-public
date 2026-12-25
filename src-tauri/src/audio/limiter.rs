//! A look-ahead peak limiter for saving: no sample leaves above the ceiling, and the gain moves
//! smoothly (it falls over the look-ahead before a peak and comes back with a release).
//!
//! The gain wanted for each frame is `ceiling / peak` (at most 1). Its minimum over the look-ahead
//! window, slowed on the way up by the release, is averaged over the same window; the sound is
//! delayed by that window, so the averaged gain at a frame never exceeds what that frame needs.

use std::collections::VecDeque;

/// -1 dBFS.
pub const CEILING: f32 = 0.891_250_9;
const LOOKAHEAD_S: f64 = 0.005;
const RELEASE_S: f64 = 0.05;

pub struct Limiter {
    ch: usize,
    ceiling: f32,
    /// Look-ahead in frames.
    len: usize,
    release: f32,
    /// The delayed sound (`len` frames once full).
    delay: VecDeque<f32>,
    /// Sliding minimum of the wanted gain over `len + 1` frames: (frame index, gain).
    mins: VecDeque<(u64, f32)>,
    /// The released minimum of the last `len` frames, and their sum.
    held: VecDeque<f32>,
    sum: f64,
    last: f32,
    /// Frames taken in.
    n: u64,
}

impl Limiter {
    pub fn new(rate: u32, channels: usize, ceiling: f32) -> Limiter {
        let len = ((LOOKAHEAD_S * rate as f64).round() as usize).max(1);
        Limiter {
            ch: channels.max(1),
            ceiling,
            len,
            release: (1.0 - (-1.0 / (RELEASE_S * rate as f64)).exp()) as f32,
            delay: VecDeque::with_capacity((len + 1) * channels.max(1)),
            mins: VecDeque::new(),
            held: VecDeque::with_capacity(len + 1),
            sum: 0.0,
            last: 1.0,
            n: 0,
        }
    }

    /// One frame in; one delayed frame out once the look-ahead is full.
    fn step(&mut self, frame: &[f32], out: &mut Vec<f32>) {
        let peak = frame.iter().fold(0f32, |m, x| m.max(x.abs()));
        let want = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
        let i = self.n;
        self.n += 1;
        while self.mins.back().is_some_and(|&(_, g)| g >= want) {
            self.mins.pop_back();
        }
        self.mins.push_back((i, want));
        while self.mins.front().is_some_and(|&(j, _)| j + (self.len as u64) < i) {
            self.mins.pop_front();
        }
        let min = self.mins.front().map_or(1.0, |&(_, g)| g);
        let h = if min < self.last { min } else { self.last + (min - self.last) * self.release };
        self.last = h;
        self.held.push_back(h);
        self.sum += h as f64;
        if self.held.len() > self.len {
            self.sum -= self.held.pop_front().unwrap_or(1.0) as f64;
        }
        self.delay.extend(frame.iter().copied());
        if self.delay.len() > self.len * self.ch {
            // Rounding of the running sum must never let a sample past the ceiling.
            let g = ((self.sum / self.held.len() as f64) as f32).min(1.0);
            for _ in 0..self.ch {
                let x = self.delay.pop_front().unwrap_or(0.0) * g;
                out.push(x.clamp(-self.ceiling, self.ceiling));
            }
        }
    }

    /// Interleaved frames in; as many frames out, `len` frames later.
    pub fn process(&mut self, samples: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(samples.len());
        for frame in samples.chunks_exact(self.ch) {
            self.step(frame, &mut out);
        }
        out
    }

    /// The frames still held back.
    pub fn finish(&mut self) -> Vec<f32> {
        let held = self.delay.len() / self.ch;
        let silence = vec![0.0; self.ch];
        let mut out = Vec::with_capacity(held * self.ch);
        for _ in 0..held {
            self.step(&silence, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(l: &mut Limiter, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        for chunk in input.chunks(999 * l.ch) {
            out.extend(l.process(chunk));
        }
        out.extend(l.finish());
        out
    }

    #[test]
    fn nothing_leaves_above_the_ceiling_and_the_length_is_kept() {
        let rate = 48_000;
        // A 2 s stereo sine at +6 dBFS with a single +12 dBFS spike.
        let mut input: Vec<f32> = (0..rate * 2)
            .flat_map(|i| {
                let x = (i as f32 * 997.0 * std::f32::consts::TAU / rate as f32).sin() * 2.0;
                [x, -x * 0.5]
            })
            .collect();
        input[48_000 * 2] = 4.0;
        let mut l = Limiter::new(rate as u32, 2, CEILING);
        let out = run(&mut l, &input);
        assert_eq!(out.len(), input.len());
        assert!(out.iter().all(|x| x.abs() <= CEILING), "max {}", out.iter().fold(0f32, |m, x| m.max(x.abs())));
        // The sine is brought close to the ceiling, not crushed.
        let late = &out[out.len() / 2 + 20_000..out.len() / 2 + 40_000];
        let peak = late.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.8 && peak <= CEILING, "{peak}");
    }

    #[test]
    fn quiet_sound_passes_unchanged_and_delayed_back_into_place() {
        let input: Vec<f32> = (0..10_000).map(|i| ((i % 100) as f32 / 100.0 - 0.5) * 0.5).collect();
        let mut l = Limiter::new(44_100, 1, CEILING);
        assert_eq!(run(&mut l, &input), input);
    }

    #[test]
    fn the_gain_moves_smoothly_around_a_peak() {
        let rate = 44_100u32;
        let mut input = vec![0.4f32; rate as usize];
        input[20_000..21_000].fill(1.0);
        let mut l = Limiter::new(rate, 1, 0.5);
        let out = run(&mut l, &input);
        assert!(out.iter().all(|x| x.abs() <= 0.5));
        // The gain (out / in) never jumps: a hard switch would step by 0.5 at once.
        let gains: Vec<f32> = out.iter().zip(&input).map(|(o, i)| o / i).collect();
        let worst = gains.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(worst < 0.01, "{worst}");
        assert!((gains[20_500] - 0.5).abs() < 1e-4);
        assert!((gains[10_000] - 1.0).abs() < 1e-6);
    }
}
