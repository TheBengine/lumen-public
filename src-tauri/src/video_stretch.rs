//! Changing the speed of a video's sound without changing its pitch: WSOLA (waveform-similarity
//! overlap-add). Windows of 40 ms are taken from the input `speed` times faster than they are laid
//! down, each one shifted by up to 10 ms to where it best continues the previous one, and
//! overlap-added with a Hann window (50 % overlap, which sums to one). Streaming: samples go in
//! as they are decoded and come out as soon as they are final. No Tauri dependency.

/// Length of a window in seconds.
const WINDOW_S: f64 = 0.040;
/// How far a window may move to fit, in seconds.
const SEEK_S: f64 = 0.010;
/// Every how many frames the fit is measured (on a mono mix): plenty for speech and music.
const STRIDE: usize = 4;

pub struct Stretcher {
    channels: usize,
    speed: f64,
    /// Window length and output hop, in frames.
    n: usize,
    hop: usize,
    seek: usize,
    window: Vec<f32>,
    /// Input not yet used up (interleaved), and the input frame it starts at.
    input: Vec<f32>,
    input_at: usize,
    /// Where the next window is taken, nominally (input frames).
    nominal: f64,
    /// Where the last window was taken (input frames), once there is one.
    last: Option<usize>,
    /// Overlap-add buffer: `hop` frames are final at a time.
    acc: Vec<f32>,
    /// Frames taken in and given out, so the end can be cut to the stretched length.
    taken: u64,
    given: u64,
}

impl Stretcher {
    /// `speed` > 1 makes the sound shorter (faster), < 1 longer.
    pub fn new(channels: usize, rate: u32, speed: f64) -> Stretcher {
        let channels = channels.max(1);
        let n = (((WINDOW_S * rate as f64) as usize).max(16) / 2) * 2;
        let hop = n / 2;
        // A periodic Hann window: at 50 % overlap the windows add up to exactly one.
        let window = (0..n).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()) as f32).collect();
        Stretcher {
            channels,
            speed: speed.clamp(0.1, 10.0),
            n,
            hop,
            seek: ((SEEK_S * rate as f64) as usize).max(1),
            window,
            input: Vec::new(),
            input_at: 0,
            nominal: 0.0,
            last: None,
            acc: vec![0.0; n * channels],
            taken: 0,
            given: 0,
        }
    }

    /// Adds interleaved samples; returns the interleaved samples that are final.
    pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
        self.input.extend_from_slice(samples);
        self.taken += (samples.len() / self.channels) as u64;
        let mut out = Vec::new();
        while self.step(&mut out, false) {}
        self.give(out)
    }

    /// Never more than the input's length at the new speed.
    fn give(&mut self, mut out: Vec<f32>) -> Vec<f32> {
        let limit = (self.taken as f64 / self.speed).round() as u64;
        let frames = (out.len() / self.channels) as u64;
        let room = limit.saturating_sub(self.given).min(frames);
        out.truncate(room as usize * self.channels);
        self.given += room;
        out
    }

    /// The rest, once the input has ended.
    pub fn finish(&mut self) -> Vec<f32> {
        let mut out = Vec::new();
        while self.step(&mut out, true) {}
        // What the last window left in the overlap buffer.
        out.extend_from_slice(&self.acc[..self.hop * self.channels]);
        self.acc.iter_mut().for_each(|v| *v = 0.0);
        self.give(out)
    }

    fn frames(&self) -> usize {
        self.input.len() / self.channels
    }

    /// The mono mix of input frame `f` (absolute), 0 outside what is held.
    fn mono(&self, f: usize) -> f32 {
        if f < self.input_at {
            return 0.0;
        }
        let i = (f - self.input_at) * self.channels;
        self.input.get(i..i + self.channels).map_or(0.0, |s| s.iter().sum::<f32>())
    }

    /// Lays down one window if there is enough input; `last_call` pads the end with silence.
    fn step(&mut self, out: &mut Vec<f32>, last_call: bool) -> bool {
        let nominal = self.nominal.round() as usize;
        let end = self.input_at + self.frames();
        let needed = nominal + self.seek + self.n;
        if needed > end && !(last_call && nominal < end) {
            return false;
        }
        let best = match self.last {
            None => nominal,
            Some(prev) => {
                // The window that best continues the previous one: compare with what followed it.
                let natural = prev + self.hop;
                let lo = nominal.saturating_sub(self.seek).max(self.input_at);
                let hi = nominal + self.seek;
                let mut best = nominal.max(lo);
                let mut best_score = f32::MIN;
                let mut k = lo;
                while k <= hi {
                    let mut score = 0.0f32;
                    let mut j = 0;
                    while j < self.hop {
                        score += self.mono(natural + j) * self.mono(k + j);
                        j += STRIDE;
                    }
                    if score > best_score {
                        best_score = score;
                        best = k;
                    }
                    k += STRIDE / 2;
                }
                best
            }
        };
        let c = self.channels;
        for i in 0..self.n {
            let f = best + i;
            if f < self.input_at {
                continue;
            }
            let at = (f - self.input_at) * c;
            let w = self.window[i];
            for ch in 0..c {
                if let Some(v) = self.input.get(at + ch) {
                    self.acc[i * c + ch] += v * w;
                }
            }
        }
        out.extend_from_slice(&self.acc[..self.hop * c]);
        self.acc.drain(..self.hop * c);
        self.acc.extend(std::iter::repeat_n(0.0, self.hop * c));
        self.last = Some(best);
        self.nominal += self.hop as f64 * self.speed;
        // Drop input no later window or comparison can reach.
        let keep_from = (self.nominal.round() as usize).saturating_sub(self.seek).min(best + self.hop).min(end);
        if keep_from > self.input_at {
            let drop = (keep_from - self.input_at) * c;
            self.input.drain(..drop.min(self.input.len()));
            self.input_at = keep_from;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: u32, seconds: f64, channels: usize) -> Vec<f32> {
        let n = (rate as f64 * seconds) as usize;
        (0..n).flat_map(|i| std::iter::repeat_n((0.5 * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32, channels)).collect()
    }

    fn run(input: &[f32], channels: usize, rate: u32, speed: f64, chunk: usize) -> Vec<f32> {
        let mut s = Stretcher::new(channels, rate, speed);
        let mut out = Vec::new();
        for part in input.chunks(chunk * channels) {
            out.extend(s.push(part));
        }
        out.extend(s.finish());
        out
    }

    /// Zero crossings per second of channel 0 (twice the frequency).
    fn crossings(x: &[f32], channels: usize, rate: u32) -> f64 {
        let mono: Vec<f32> = x.chunks_exact(channels).map(|f| f[0]).collect();
        let c = mono.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        c as f64 / (mono.len() as f64 / rate as f64)
    }

    #[test]
    fn faster_is_shorter_at_the_same_pitch() {
        let rate = 48_000;
        let input = sine(440.0, rate, 2.0, 2);
        for speed in [2.0, 1.5, 0.5] {
            let out = run(&input, 2, rate, speed, 1000);
            let frames = out.len() / 2;
            let expected = 2.0 * rate as f64 / speed;
            assert!((frames as f64 - expected).abs() <= 1.0, "{speed}: {frames} frames, expected {expected}");
            // Leave out the fade-in and fade-out half windows.
            let edge = 2 * 2000;
            let pitch = crossings(&out[edge..out.len() - edge], 2, rate) / 2.0;
            assert!((pitch - 440.0).abs() < 8.0, "{speed}: {pitch} Hz");
        }
    }

    #[test]
    fn the_level_stays_where_windows_overlap() {
        let rate = 16_000;
        let input = vec![0.25f32; rate as usize];
        let out = run(&input, 1, rate, 1.0, 333);
        let mid = &out[2000..out.len() - 2000];
        assert!(mid.iter().all(|v| (v - 0.25).abs() < 1e-3), "{:?}", &mid[..8]);
    }

    #[test]
    fn chunk_sizes_do_not_matter() {
        let rate = 22_050;
        let input = sine(300.0, rate, 1.0, 1);
        let a = run(&input, 1, rate, 1.25, 64);
        let b = run(&input, 1, rate, 1.25, 5000);
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-5));
    }
}
