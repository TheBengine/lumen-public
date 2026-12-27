//! Even loudness: the gain a sound is played with, so one follows another equally loud. Sounds of an
//! album played in order share one gain, which keeps the album's own quiet and loud songs.

use super::queue::TrackNumber;
use super::tags::ReplayGain;

/// What every sound is brought to, LUFS (what Apple's Sound Check uses). Louder targets leave quiet
/// recordings behind, because their peaks have no room.
pub const TARGET_LUFS: f64 = -16.0;
/// ReplayGain's own target, LUFS.
const REPLAY_GAIN_LUFS: f64 = -18.0;
/// No peak is raised above this, dBFS.
const PEAK_DB: f64 = -1.0;
/// No sound is raised more than this, dB: what is that quiet is mostly noise.
const MAX_RAISE_DB: f64 = 15.0;
/// Sounds of one album looked at, at most.
pub const ALBUM_MAX: usize = 60;

/// How loud one sound is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// LUFS; None for silence.
    pub lufs: Option<f64>,
    /// The highest peak, dBFS.
    pub peak_db: Option<f64>,
    pub seconds: f64,
}

fn gain_to_target(lufs: f64, peak_db: Option<f64>) -> f64 {
    let room = peak_db.map_or(0.0, |p| PEAK_DB - p);
    // Turned down as far as it takes, up only as far as the peaks allow.
    let g = TARGET_LUFS - lufs;
    if g <= 0.0 { g } else { g.min(room.max(0.0)).min(MAX_RAISE_DB) }
}

/// The gain for sounds played as one, dB: their loudness together, by length; None when silent.
pub fn gain(sounds: &[Loudness]) -> Option<f64> {
    let (mut energy, mut seconds) = (0.0, 0.0);
    for s in sounds {
        if let Some(l) = s.lufs {
            energy += 10f64.powf(l / 10.0) * s.seconds;
            seconds += s.seconds;
        }
    }
    if seconds <= 0.0 {
        return None;
    }
    let peak = sounds.iter().filter_map(|s| s.peak_db).reduce(f64::max);
    Some(gain_to_target(10.0 * (energy / seconds).log10(), peak))
}

/// The gain the file's own ReplayGain values ask for: the album's or the sound's.
pub fn tagged_gain(rg: &ReplayGain, album: bool) -> Option<f64> {
    let (gain, peak) = if album { (rg.album_gain_db?, rg.album_peak) } else { (rg.track_gain_db?, rg.track_peak) };
    let peak_db = peak.filter(|p| *p > 0.0).map(|p| 20.0 * p.log10());
    Some(gain_to_target(REPLAY_GAIN_LUFS - gain, peak_db))
}

/// The sounds around `at` in the play order that belong to the same album, as a range.
pub fn album_run(order: &[Option<TrackNumber>], at: usize) -> std::ops::Range<usize> {
    let album = |i: usize| order.get(i).and_then(Option::as_ref).map(|n| n.album.as_str());
    // An untagged album is "\0" (see queue.rs), which is no album.
    let Some(mine) = album(at).filter(|a| a.split('\0').nth(1).is_some_and(|name| !name.is_empty())) else { return at..at + 1 };
    let from = (0..at).rev().take_while(|&i| album(i) == Some(mine)).last().unwrap_or(at);
    let to = (at + 1..order.len()).take_while(|&i| album(i) == Some(mine)).last().unwrap_or(at) + 1;
    if to - from <= ALBUM_MAX { from..to } else { at..at + 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(lufs: f64, peak_db: f64) -> Loudness {
        Loudness { lufs: Some(lufs), peak_db: Some(peak_db), seconds: 100.0 }
    }
    fn near(a: Option<f64>, b: f64) {
        assert!(a.is_some_and(|a| (a - b).abs() < 0.01), "{a:?} instead of {b}");
    }

    #[test]
    fn loud_sounds_go_down_and_quiet_ones_up_as_far_as_their_peaks_allow() {
        near(gain(&[sound(-9.0, 0.3)]), -7.0);
        near(gain(&[sound(-20.0, -8.0)]), 4.0);
        near(gain(&[sound(-20.0, -3.0)]), 2.0);
        near(gain(&[sound(-20.0, 0.5)]), 0.0);
        near(gain(&[sound(-60.0, -50.0)]), 15.0);
        assert_eq!(gain(&[Loudness { lufs: None, peak_db: None, seconds: 5.0 }]), None);
        assert_eq!(gain(&[]), None);
    }

    #[test]
    fn an_album_counts_as_one_sound() {
        // The loud half decides: -10 and -30 together are 3 dB under -10.
        near(gain(&[sound(-10.0, -0.5), sound(-30.0, -20.0)]), -16.0 + 13.0 - 0.04);
        // The highest peak anywhere holds for all.
        near(gain(&[sound(-20.0, -10.0), sound(-20.0, -2.0)]), 1.0);
    }

    #[test]
    fn replay_gain_is_moved_to_our_target() {
        let rg = ReplayGain { track_gain_db: Some(-6.0), track_peak: Some(1.0), album_gain_db: Some(3.0), album_peak: Some(0.5) };
        near(tagged_gain(&rg, false), -4.0);
        near(tagged_gain(&rg, true), 5.0);
        assert_eq!(tagged_gain(&ReplayGain { album_gain_db: None, ..rg }, true), None);
    }

    #[test]
    fn an_album_is_the_run_of_its_songs_around_this_one() {
        let n = |album: &str| Some(TrackNumber::new(&format!("x\0{album}"), 1, 1));
        let order = [n("a"), n("b"), n("b"), n("b"), None, n("b"), n(""), n("")];
        assert_eq!(album_run(&order, 2), 1..4);
        assert_eq!(album_run(&order, 1), 1..4);
        assert_eq!(album_run(&order, 3), 1..4);
        assert_eq!(album_run(&order, 0), 0..1);
        assert_eq!(album_run(&order, 4), 4..5);
        assert_eq!(album_run(&order, 6), 6..7);
        assert_eq!(album_run(&vec![n("b"); ALBUM_MAX + 1], 5), 5..6);
    }
}
