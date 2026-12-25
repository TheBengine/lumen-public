//! Channel layouts and mixing: surround to stereo (by speaker position), stereo to mono, mono to
//! stereo.

const K: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The usual WAVEFORMATEXTENSIBLE mask for a channel count (what Windows and FFmpeg assume).
pub fn default_layout(channels: usize) -> u32 {
    match channels {
        1 => 0x4,
        2 => 0x3,
        3 => 0x7,
        4 => 0x33,
        5 => 0x37,
        6 => 0x3F,
        7 => 0x70F,
        8 => 0x63F,
        _ => 0,
    }
}

/// Speaker position of each channel, in channel order (the set bits of the mask, lowest first).
/// A mask that does not match the count is replaced by the usual layout; channels beyond the
/// mask get 0 (unknown position).
pub fn speakers(layout: u32, channels: usize) -> Vec<u32> {
    let mask = if layout.count_ones() as usize == channels { layout } else { default_layout(channels) };
    let mut out: Vec<u32> = (0..32).map(|b| 1u32 << b).filter(|b| mask & b != 0).collect();
    out.resize(channels, 0);
    out
}

/// Left/right weights of a speaker: centres -3 dB to both sides, surrounds and backs -3 dB to their
/// side, LFE left out.
fn stereo_weights(speaker: u32) -> [f32; 2] {
    match speaker {
        0x1 | 0x40 | 0x10_0000 => [1.0, 0.0],               // front left (of centre, wide)
        0x2 | 0x80 | 0x20_0000 => [0.0, 1.0],               // front right (of centre, wide)
        0x8 => [0.0, 0.0],                                 // LFE
        0x10 | 0x200 | 0x1000 | 0x8000 | 0x40_0000 => [K, 0.0], // back, side, top front/back left
        0x20 | 0x400 | 0x4000 | 0x2_0000 | 0x80_0000 => [0.0, K], // the same on the right
        _ => [K, K],                                       // centres, top centres, unknown
    }
}

/// Mixes interleaved frames from `from` to `to` channels (1 or 2 when they differ).
#[derive(Debug, Clone)]
pub struct Mix {
    from: usize,
    to: usize,
    /// Left/right weight per input channel (for `to` = 1, the mono is (L + R) / 2).
    weights: Vec<[f32; 2]>,
}

impl Mix {
    pub fn new(from: usize, to: usize, layout: u32) -> Mix {
        let weights = if from <= 2 {
            match from {
                1 => vec![[1.0, 1.0]],
                _ => vec![[1.0, 0.0], [0.0, 1.0]],
            }
        } else {
            let mut w: Vec<[f32; 2]> = speakers(layout, from).into_iter().map(stereo_weights).collect();
            // Normalise so a full-scale signal on every channel cannot clip.
            let sum = w.iter().fold([0f32, 0f32], |a, x| [a[0] + x[0], a[1] + x[1]]);
            let norm = 1.0 / sum[0].max(sum[1]).max(1.0);
            w.iter_mut().for_each(|x| *x = [x[0] * norm, x[1] * norm]);
            w
        };
        Mix { from, to, weights }
    }

    pub fn is_identity(&self) -> bool {
        self.from == self.to
    }

    pub fn apply(&self, samples: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(samples.len() / self.from * self.to);
        for f in samples.chunks_exact(self.from) {
            let (mut l, mut r) = (0f32, 0f32);
            for (x, w) in f.iter().zip(&self.weights) {
                l += x * w[0];
                r += x * w[1];
            }
            if self.to == 1 {
                out.push(if self.from == 1 { f[0] } else { (l + r) * 0.5 });
            } else {
                out.push(l);
                out.push(r);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stereo result of a signal of 1.0 on channel `on` only.
    fn one(layout: u32, channels: usize, on: usize) -> [f32; 2] {
        let mut f = vec![0.0; channels];
        f[on] = 1.0;
        let out = Mix::new(channels, 2, layout).apply(&f);
        [out[0], out[1]]
    }

    #[test]
    fn quad_keeps_the_rear_sides() {
        let bl = one(0x33, 4, 2);
        let br = one(0x33, 4, 3);
        assert!(bl[0] > 0.3 && bl[1] == 0.0, "{bl:?}");
        assert!(br[1] > 0.3 && br[0] == 0.0, "{br:?}");
    }

    #[test]
    fn five_one_drops_lfe_and_centres_the_centre() {
        let c = one(0x3F, 6, 2);
        assert!(c[0] > 0.2 && (c[0] - c[1]).abs() < 1e-6);
        assert_eq!(one(0x3F, 6, 3), [0.0, 0.0]);
        let sl = one(0x3F, 6, 4);
        assert!(sl[0] > 0.2 && sl[1] == 0.0);
        // Full scale everywhere never clips.
        let all = Mix::new(6, 2, 0x3F).apply(&[1.0; 6]);
        assert!(all[0] <= 1.0 + 1e-6 && all[1] <= 1.0 + 1e-6);
    }

    #[test]
    fn seven_one_keeps_the_side_channels() {
        // 7.1: FL FR FC LFE BL BR SL SR
        let sl = one(0x63F, 8, 6);
        let sr = one(0x63F, 8, 7);
        assert!(sl[0] > 0.1 && sl[1] == 0.0, "{sl:?}");
        assert!(sr[1] > 0.1 && sr[0] == 0.0, "{sr:?}");
    }

    #[test]
    fn two_point_one_is_not_read_as_a_centre() {
        // FL FR LFE (0x0B): the third channel is the LFE.
        assert_eq!(one(0x0B, 3, 2), [0.0, 0.0]);
        // Without a mask, three channels are L R C.
        let c = one(0, 3, 2);
        assert!(c[0] > 0.2 && c[0] == c[1]);
    }

    #[test]
    fn mono_and_stereo() {
        assert_eq!(Mix::new(2, 1, 0).apply(&[0.5, 0.1]), vec![0.3]);
        assert_eq!(Mix::new(1, 2, 0).apply(&[0.5]), vec![0.5, 0.5]);
        assert!(Mix::new(2, 2, 0).is_identity());
        assert_eq!(speakers(0x3F, 6), vec![1, 2, 4, 8, 16, 32]);
        assert_eq!(speakers(0, 10).len(), 10);
    }
}
