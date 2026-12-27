//! Which files beside a video are other episodes of the same season, from their names alone.

use std::path::{Path, PathBuf};

use crate::error::MediaError;
use crate::scan::{classify, MediaKind};

/// Where an episode stands: the show as written before the number, its season and its number.
#[derive(Debug, PartialEq, Eq)]
struct Episode {
    show: String,
    season: u32,
    number: u32,
}

/// The digits at the start of `s`, at most `max` of them, and what follows.
fn digits(s: &str, max: usize) -> Option<(u32, &str)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 || n > max {
        return None;
    }
    Some((s[..n].parse().ok()?, &s[n..]))
}

/// "S01E02", "s1 e2", "S01.E02" at the start of `s`, or "1x02".
fn number_at(s: &str) -> Option<(u32, u32)> {
    if let Some(rest) = s.strip_prefix('s') {
        let (season, rest) = digits(rest, 2)?;
        let rest = rest.trim_start_matches([' ', '.', '_', '-']).strip_prefix('e')?;
        return Some((season, digits(rest.trim_start_matches('p'), 4)?.0));
    }
    let (season, rest) = digits(s, 2)?;
    let (number, after) = digits(rest.strip_prefix('x')?, 3)?;
    // "10x15" is an episode, "10x15cm" is not.
    (!after.starts_with(|c: char| c.is_alphanumeric())).then_some((season, number))
}

/// The letters and digits of `s`: "The.Show" and "The Show" are the same.
fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn episode(stem: &str) -> Option<Episode> {
    let name = stem.to_lowercase();
    let mut before = None;
    for (i, c) in name.char_indices() {
        let starts_word = !before.is_some_and(char::is_alphanumeric);
        if starts_word {
            if let Some((season, number)) = number_at(&name[i..]) {
                return Some(Episode { show: plain(&name[..i]), season, number });
            }
        }
        before = Some(c);
    }
    None
}

/// The other episodes of the season of `path` in its folder, the nearest first (the next one
/// before the previous one).
pub fn beside(path: &Path) -> Result<Vec<PathBuf>, MediaError> {
    let of = |p: &Path| p.file_stem().and_then(|s| s.to_str()).and_then(episode);
    let (Some(own), Some(dir)) = (of(path), path.parent()) else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let p = item?.path();
        if !matches!(classify(&p), Some((MediaKind::Video, _))) {
            continue;
        }
        if let Some(e) = of(&p).filter(|e| e.show == own.show && e.season == own.season && e.number != own.number) {
            found.push((e.number.abs_diff(own.number), e.number < own.number, p));
        }
    }
    found.sort();
    Ok(found.into_iter().map(|f| f.2).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_season_and_episode_from_common_names() {
        let is = |name: &str, show: &str, season, number| assert_eq!(episode(name), Some(Episode { show: show.into(), season, number }), "{name}");
        is("The.Show.S01E02.1080p", "theshow", 1, 2);
        is("The Show - s1 e12 - Title", "theshow", 1, 12);
        is("Show 2x05", "show", 2, 5);
        is("S03.E07", "", 3, 7);
        is("Ærø S01E02", "ærø", 1, 2);
        for name in ["Holiday 2024", "Movie 1920x1080", "Box 10x15cm", "Glasses01e02", ""] {
            assert_eq!(episode(name), None, "{name}");
        }
    }

    #[test]
    fn takes_the_nearest_episodes_of_the_same_season() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["A.S01E01.mkv", "A S01E02.mp4", "A S01E03.mkv", "A S01E05.mkv", "A S01E02.srt", "A S02E02.mkv", "B S01E03.mkv", "A S01E02 again.mkv"] {
            std::fs::write(dir.path().join(n), b"").unwrap();
        }
        let names: Vec<_> = beside(&dir.path().join("A S01E02.mp4")).unwrap().iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_string()).collect();
        assert_eq!(names, ["A S01E03.mkv", "A.S01E01.mkv", "A S01E05.mkv"]);
        assert!(beside(&dir.path().join("Holiday.mkv")).unwrap().is_empty());
    }
}
