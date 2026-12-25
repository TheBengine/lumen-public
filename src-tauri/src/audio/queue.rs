//! The order a folder of sound plays in: album by album (in the order the albums first appear),
//! each by disc and track number, when every file has a track number (else as listed); or
//! shuffled, starting with the sound playing now.

use std::path::Path;

use lofty::prelude::*;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueMode {
    Folder,
    Shuffle,
}

/// Where a file sits in its album, from its tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackNumber {
    /// Album artist and album, in lower case ("" when untagged): tracks of one album share it.
    pub album: String,
    pub disc: u32,
    pub track: u32,
}

impl TrackNumber {
    pub fn new(album: &str, disc: u32, track: u32) -> TrackNumber {
        TrackNumber { album: album.to_lowercase(), disc, track }
    }
}

/// The album, disc and track from the file's tags (`None` without a track number). Reads only the
/// tags, not the pictures.
pub fn track_number(path: &Path) -> Option<TrackNumber> {
    let opts = lofty::config::ParseOptions::new().read_properties(false).read_cover_art(false);
    let read = || -> Result<lofty::file::TaggedFile, Box<dyn std::error::Error>> { Ok(lofty::probe::Probe::open(path)?.options(opts).guess_file_type()?.read()?) };
    let file = match read() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("lumen: no track number read from {}: {e}", path.display());
            return None;
        }
    };
    let tag = file.primary_tag().or_else(|| file.first_tag())?;
    let track = tag.track().filter(|&t| t > 0)?;
    let album_artist = tag.get_string(ItemKey::AlbumArtist).unwrap_or_default();
    let album = tag.album().unwrap_or_default();
    Some(TrackNumber::new(&format!("{album_artist}\u{0}{album}"), tag.disk().filter(|&d| d > 0).unwrap_or(1), track))
}

/// A small, seedable generator (SplitMix64) so a shuffle can be repeated.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `paths` in play order. `numbers` gives each file's album, disc and track for the folder order;
/// a shuffle starts with `first` (the sound playing), so Repeat off plays every other one after it.
pub fn order(paths: Vec<String>, mode: QueueMode, seed: u64, numbers: &[Option<TrackNumber>], first: Option<&str>) -> Vec<String> {
    match mode {
        QueueMode::Folder => {
            if numbers.len() != paths.len() || numbers.iter().any(Option::is_none) {
                return paths;
            }
            // Each album where it first appears in the listing.
            let mut albums: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
            for (i, n) in numbers.iter().enumerate() {
                if let Some(n) = n {
                    albums.entry(n.album.as_str()).or_insert(i);
                }
            }
            let mut keyed: Vec<((usize, u32, u32), usize, String)> = paths
                .into_iter()
                .enumerate()
                .map(|(i, p)| {
                    let key = numbers[i].as_ref().map_or((usize::MAX, u32::MAX, u32::MAX), |n| (albums[n.album.as_str()], n.disc, n.track));
                    (key, i, p)
                })
                .collect();
            keyed.sort();
            keyed.into_iter().map(|(_, _, p)| p).collect()
        }
        QueueMode::Shuffle => {
            let mut out = paths;
            let mut rng = Rng(seed);
            // Fisher–Yates.
            for i in (1..out.len()).rev() {
                let j = rng.below(i + 1);
                out.swap(i, j);
            }
            if let Some(i) = first.and_then(|f| out.iter().position(|p| p == f)) {
                let current = out.remove(i);
                out.insert(0, current);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("f{i}")).collect()
    }

    fn n(album: &str, disc: u32, track: u32) -> Option<TrackNumber> {
        Some(TrackNumber::new(album, disc, track))
    }

    #[test]
    fn folder_order_uses_track_numbers_only_when_all_have_one() {
        let paths = names(3);
        let nums = [n("", 1, 3), n("", 1, 1), n("", 2, 1)];
        assert_eq!(order(paths.clone(), QueueMode::Folder, 0, &nums, None), ["f1", "f0", "f2"]);
        let some = [n("", 1, 3), None, n("", 1, 1)];
        assert_eq!(order(paths.clone(), QueueMode::Folder, 0, &some, None), paths);
    }

    #[test]
    fn albums_in_one_folder_play_one_after_the_other() {
        // Listed by name: A1 B1 A2 B2 B3; album B first appears second.
        let paths = names(5);
        let nums = [n("Band\u{0}A", 1, 1), n("Band\u{0}b", 1, 1), n("Band\u{0}A", 1, 2), n("band\u{0}B", 1, 2), n("Band\u{0}B", 1, 3)];
        assert_eq!(order(paths, QueueMode::Folder, 0, &nums, None), ["f0", "f2", "f1", "f3", "f4"]);
        // Singles: each its own album, every one track 1, stay as listed.
        let singles = [n("x", 1, 1), n("y", 1, 1), n("z", 1, 1)];
        assert_eq!(order(names(3), QueueMode::Folder, 0, &singles, None), names(3));
    }

    #[test]
    fn shuffle_starts_with_the_sound_playing() {
        for seed in 0..20 {
            let o = order(names(50), QueueMode::Shuffle, seed, &[], Some("f0"));
            assert_eq!(o[0], "f0");
            assert_eq!(o.len(), 50);
        }
        assert_eq!(order(names(3), QueueMode::Shuffle, 1, &[], Some("gone")).len(), 3);
    }

    #[test]
    fn shuffle_is_a_repeatable_permutation() {
        let a = order(names(50), QueueMode::Shuffle, 7, &[], None);
        let b = order(names(50), QueueMode::Shuffle, 7, &[], None);
        let c = order(names(50), QueueMode::Shuffle, 8, &[], None);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, names(50));
        let mut sorted = a.clone();
        sorted.sort_by_key(|s| s[1..].parse::<u32>().unwrap());
        assert_eq!(sorted, names(50));
    }
}
