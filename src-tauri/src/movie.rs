//! Movie mode support: remembered playback positions and subtitles next to a video (SRT and
//! WebVTT, converted to WebVTT for the player).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::db::Db;
use crate::error::MediaError;

/// Positions closer than this to the start are not worth resuming.
const MIN_RESUME_S: f64 = 10.0;
/// A video watched to within this much of the end (or 97 %) counts as finished: next time it
/// starts from the beginning.
const END_MARGIN_S: f64 = 30.0;
/// Rows kept; the oldest go first.
const MAX_POSITIONS: i64 = 2000;
/// Subtitle files larger than this are not subtitles.
const MAX_SUBTITLE_BYTES: u64 = 16 * 1024 * 1024;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Whether `position` of `duration` is a place to come back to.
pub fn worth_resuming(position: f64, duration: f64) -> bool {
    position.is_finite()
        && duration.is_finite()
        && position >= MIN_RESUME_S
        && position < duration - END_MARGIN_S
        && position < duration * 0.97
}

impl Db {
    /// Remembers where `path` (as it is on disk: `size`, `modified_ms`) was left; a finished or
    /// barely started video forgets its position.
    pub fn set_position(&self, path: &str, size: u64, modified_ms: i64, position: f64, duration: f64) -> Result<(), MediaError> {
        let key = path.to_lowercase();
        if !worth_resuming(position, duration) {
            self.conn.execute("DELETE FROM playback_positions WHERE path_key = ?1", [&key])?;
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO playback_positions (path_key, size, modified_ms, position, duration, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(path_key) DO UPDATE SET size = excluded.size, modified_ms = excluded.modified_ms,
                 position = excluded.position, duration = excluded.duration, updated_ms = excluded.updated_ms",
            rusqlite::params![key, size as i64, modified_ms, position, duration, now_ms()],
        )?;
        self.conn.execute(
            "DELETE FROM playback_positions WHERE path_key IN (
                 SELECT path_key FROM playback_positions ORDER BY updated_ms DESC LIMIT -1 OFFSET ?1)",
            [MAX_POSITIONS],
        )?;
        Ok(())
    }

    /// Where `path` was left, if it is still the same file.
    pub fn position(&self, path: &str, size: u64, modified_ms: i64) -> Result<Option<f64>, MediaError> {
        let mut stmt = self.conn.prepare("SELECT size, modified_ms, position FROM playback_positions WHERE path_key = ?1")?;
        let mut rows = stmt.query([path.to_lowercase()])?;
        Ok(match rows.next()? {
            Some(r) if r.get::<_, i64>(0)? == size as i64 && r.get::<_, i64>(1)? == modified_ms => Some(r.get(2)?),
            _ => None,
        })
    }
}

/// A subtitle file that belongs to a video.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Subtitle {
    pub path: String,
    /// What the menu shows: the language part of the name ("da", "English"), else the file name.
    pub label: String,
    /// A two- or three-letter language code from the name, when there is one.
    pub lang: Option<String>,
}

/// Subtitle files next to `video`: `<stem>.srt`, `<stem>.<lang>.srt`, `<stem> (English).vtt`, ...
pub fn find_subtitles(video: &Path) -> Result<Vec<Subtitle>, MediaError> {
    let dir = video.parent().unwrap_or_else(|| Path::new("."));
    let stem = video.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let items: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|i| i.ok().map(|i| i.path())).collect();
    // Other videos here whose names extend this one's ("Film 2" next to "Film"): their subtitles
    // are theirs.
    let longer: Vec<String> = items
        .iter()
        .filter(|p| matches!(crate::scan::classify(p), Some((crate::scan::MediaKind::Video, _))))
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .filter(|s| s.len() > stem.len() && s.starts_with(&stem))
        .collect();
    let mut out = Vec::new();
    for p in items {
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if ext != "srt" && ext != "vtt" {
            continue;
        }
        let name_stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let lower = name_stem.to_lowercase();
        if !lower.starts_with(&stem) || longer.iter().any(|l| lower.starts_with(l.as_str())) {
            continue;
        }
        let rest = name_stem[stem.len()..].trim_matches(|c: char| c == '.' || c == ' ' || c == '_' || c == '-' || c == '(' || c == ')' || c == '[' || c == ']');
        // "<stem>.srt" or "<stem><sep><tag>.srt"; another video's name that merely starts with the
        // stem ("Movie 2.srt" for "Movie.mp4") has no separator and is left out.
        let next = lower[stem.len()..].chars().next();
        if !rest.is_empty() && !matches!(next, Some('.' | ' ' | '_' | '-' | '(' | '[')) {
            continue;
        }
        let lang = rest.split(['.', ' ', '_']).find(|t| (2..=3).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphabetic())).map(|t| t.to_lowercase());
        let label = if rest.is_empty() { "Subtitles".to_string() } else { rest.to_string() };
        out.push(Subtitle { path: p.to_string_lossy().into_owned(), label, lang });
    }
    out.sort_by_key(|s| s.label.to_lowercase());
    Ok(out)
}

/// Text of a subtitle file: UTF-8 (with or without BOM), UTF-16 with BOM, else Windows-1252 (as
/// most old SRT files are).
fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |le: bool, b: &[u8]| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(true, rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(false, rest);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| windows_1252(b)).collect(),
    }
}

fn windows_1252(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F,
        0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    match b {
        0x80..=0x9F => char::from_u32(HIGH[(b - 0x80) as usize] as u32).unwrap_or('?'),
        _ => b as char,
    }
}

/// SRT to WebVTT: a header, `.` instead of `,` in times, cue numbers dropped. WebVTT passes as is.
pub fn to_webvtt(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.trim_start().starts_with("WEBVTT") {
        return text;
    }
    let mut out = String::from("WEBVTT\n\n");
    for block in text.split("\n\n") {
        let lines: Vec<&str> = block.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(t) = lines.iter().position(|l| l.contains("-->")) else { continue };
        out.push_str(&lines[t].replace(',', "."));
        out.push('\n');
        for l in &lines[t + 1..] {
            out.push_str(l);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// The WebVTT text of a subtitle file.
pub fn read_subtitles(path: &Path) -> Result<String, MediaError> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext != "srt" && ext != "vtt" {
        return Err(MediaError::Unsupported(format!("{ext} is not a subtitle file")));
    }
    let md = std::fs::metadata(path)?;
    if md.len() > MAX_SUBTITLE_BYTES {
        return Err(MediaError::Unsupported("the subtitle file is too large".into()));
    }
    Ok(to_webvtt(&decode_text(&std::fs::read(path)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn positions_are_kept_only_when_worth_resuming() {
        let db = Db::open_in_memory().unwrap();
        db.set_position("C:\\M\\a.mkv", 10, 5, 600.0, 7200.0).unwrap();
        assert_eq!(db.position("c:\\m\\A.MKV", 10, 5).unwrap(), Some(600.0));
        // A changed file starts over.
        assert_eq!(db.position("C:\\M\\a.mkv", 11, 5).unwrap(), None);
        // Finished, or barely started: forgotten.
        db.set_position("C:\\M\\a.mkv", 10, 5, 7190.0, 7200.0).unwrap();
        assert_eq!(db.position("C:\\M\\a.mkv", 10, 5).unwrap(), None);
        db.set_position("C:\\M\\b.mkv", 1, 1, 3.0, 7200.0).unwrap();
        assert_eq!(db.position("C:\\M\\b.mkv", 1, 1).unwrap(), None);
        assert!(!worth_resuming(f64::NAN, 100.0));
    }

    #[test]
    fn srt_becomes_webvtt() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\nHej\r\nmed dig\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n<i>Farvel</i>\r\n";
        assert_eq!(
            to_webvtt(srt),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHej\nmed dig\n\n00:00:03.000 --> 00:00:04.000\n<i>Farvel</i>\n\n"
        );
        assert_eq!(to_webvtt("WEBVTT\n\n00:01.000 --> 00:02.000\nx\n"), "WEBVTT\n\n00:01.000 --> 00:02.000\nx\n");
    }

    #[test]
    fn text_encodings() {
        assert_eq!(decode_text(&[0xEF, 0xBB, 0xBF, b'a', 0xC3, 0xA6]), "aæ");
        assert_eq!(decode_text(&[b'b', 0xE6, 0xF8, 0xE5, 0x93, 0x94]), "bæøå\u{201C}\u{201D}");
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
    }

    #[test]
    fn finds_the_videos_subtitles_only() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["Film.mkv", "Film 2.mkv", "Film.srt", "Film.da.srt", "Film (English).vtt", "Film 2.srt", "Filmen.srt", "Other.srt", "Film.txt"] {
            fs::write(dir.path().join(n), b"x").unwrap();
        }
        let subs = find_subtitles(&dir.path().join("Film.mkv")).unwrap();
        let labels: Vec<_> = subs.iter().map(|s| (s.label.as_str(), s.lang.as_deref())).collect();
        assert_eq!(labels, vec![("da", Some("da")), ("English", None), ("Subtitles", None)]);
        // "Film 2.srt" belongs to "Film 2.mkv".
        let subs = find_subtitles(&dir.path().join("Film 2.mkv")).unwrap();
        assert_eq!(subs.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), vec!["Subtitles"]);
    }
}
