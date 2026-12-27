//! Movie mode support: remembered playback positions, the films to continue watching, and
//! subtitles next to a video or in its Subs folder (SRT, ASS/SSA and WebVTT, converted to WebVTT
//! for the player).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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
/// Only videos at least this long are offered to continue watching: films and episodes, not clips.
const CONTINUE_MIN_S: f64 = 15.0 * 60.0;
/// Films listed to continue watching.
pub const CONTINUE_LIMIT: usize = 6;
/// Rows looked at to find them (files may have been deleted, moved or replaced since).
const CONTINUE_CANDIDATES: usize = 40;
/// How long the list waits for a slow drive (asleep, or a share that is offline).
const CONTINUE_WAIT: Duration = Duration::from_millis(1500);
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

    /// Long videos that were left partway, the latest first.
    fn unfinished(&self) -> Result<Vec<LeftAt>, MediaError> {
        let mut stmt = self.conn.prepare(
            "SELECT path_key, size, modified_ms, position, duration FROM playback_positions
             WHERE duration >= ?1 ORDER BY updated_ms DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![CONTINUE_MIN_S, CONTINUE_CANDIDATES as i64], |r| {
            Ok(LeftAt { path: r.get(0)?, size: r.get::<_, i64>(1)? as u64, modified_ms: r.get(2)?, position: r.get(3)?, duration: r.get(4)? })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Forgets where `path` was left: it starts from the beginning and is no longer listed.
    pub fn forget_position(&self, path: &str) -> Result<(), MediaError> {
        self.conn.execute("DELETE FROM playback_positions WHERE path_key = ?1", [path.to_lowercase()])?;
        Ok(())
    }
}

/// A stored position; `path` is the lower-cased key.
#[derive(Debug, Clone, PartialEq)]
pub struct LeftAt {
    path: String,
    size: u64,
    modified_ms: i64,
    position: f64,
    duration: f64,
}

/// A film to continue watching.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueItem {
    pub path: String,
    /// The file name without its extension.
    pub name: String,
    /// The folder it is in.
    pub folder: String,
    pub position: f64,
    pub duration: f64,
}

impl ContinueItem {
    fn new(path: &Path, left: &LeftAt) -> ContinueItem {
        ContinueItem {
            path: path.to_string_lossy().into_owned(),
            name: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            folder: path.parent().map(crate::launch::display).unwrap_or_default(),
            position: left.position,
            duration: left.duration,
        }
    }
}

/// The film `left` is about, named as on disk; `None` when it is gone or another file took its place.
fn still_there(left: &LeftAt) -> Option<ContinueItem> {
    let md = std::fs::metadata(&left.path).ok()?;
    let same = md.is_file() && md.len() == left.size && crate::scan::modified_ms(&md) == left.modified_ms;
    same.then(|| ContinueItem::new(&crate::commands::on_disk_case(Path::new(&left.path)), left))
}

/// The newest of `rows` that can still be watched, at most `limit`. Every drive is asked at the
/// same time, so one that is slow does not hold up the others; films on a drive that has not
/// answered after `wait` are listed unchecked, as they are stored.
pub fn continue_watching(rows: Vec<LeftAt>, limit: usize, wait: Duration) -> Vec<ContinueItem> {
    continue_with(rows, limit, wait, still_there)
}

fn continue_with(rows: Vec<LeftAt>, limit: usize, wait: Duration, check: fn(&LeftAt) -> Option<ContinueItem>) -> Vec<ContinueItem> {
    let mut found: Vec<Option<ContinueItem>> = rows.iter().map(|r| Some(ContinueItem::new(Path::new(&r.path), r))).collect();
    let mut drives: Vec<(PathBuf, Vec<(usize, LeftAt)>)> = Vec::new();
    for (i, row) in rows.into_iter().enumerate() {
        let root = Path::new(&row.path).ancestors().last().unwrap_or(Path::new("")).to_path_buf();
        match drives.iter_mut().find(|(r, _)| *r == root) {
            Some((_, list)) => list.push((i, row)),
            None => drives.push((root, vec![(i, row)])),
        }
    }
    let (tx, rx) = mpsc::channel();
    for (_, list) in drives {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for (i, row) in list {
                if tx.send((i, check(&row))).is_err() {
                    return; // The list was given without this drive.
                }
            }
        });
    }
    drop(tx);
    let until = Instant::now() + wait;
    while let Ok((i, item)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        found[i] = item;
    }
    found.into_iter().flatten().take(limit).collect()
}

/// Reads the stored positions; [`continue_watching`] then checks them without the database lock.
pub fn unfinished(db: &Db) -> Result<Vec<LeftAt>, MediaError> {
    db.unfinished()
}

pub fn continue_list(rows: Vec<LeftAt>) -> Vec<ContinueItem> {
    continue_watching(rows, CONTINUE_LIMIT, CONTINUE_WAIT)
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

const SUBTITLE_EXTS: [&str; 6] = ["srt", "vtt", "ass", "ssa", "sup", "idx"];
/// Subtitles drawn as pictures (Blu-ray, DVD): only the film engine shows them.
const PICTURE_SUBTITLE_EXTS: [&str; 2] = ["sup", "idx"];
/// Folders next to a film that hold its subtitles.
const SUBTITLE_DIRS: [&str; 3] = ["subs", "subtitles", "sub"];

fn lower_ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn is_subtitle(p: &Path) -> bool {
    SUBTITLE_EXTS.contains(&lower_ext(p).as_str())
}

fn is_video(p: &Path) -> bool {
    matches!(crate::scan::classify(p), Some((crate::scan::MediaKind::Video, _)))
}

fn lower_stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn list_dir(dir: &Path) -> Result<Vec<PathBuf>, MediaError> {
    Ok(std::fs::read_dir(dir)?.filter_map(|i| i.ok().map(|i| i.path())).collect())
}

/// The language a word of a subtitle's name stands for: a two- or three-letter code as it is, an
/// English or own language name as its code.
fn language_of(word: &str) -> Option<String> {
    const NAMES: [(&str, &str); 44] = [
        ("danish", "da"), ("dansk", "da"), ("english", "en"), ("swedish", "sv"), ("svenska", "sv"), ("norwegian", "no"),
        ("norsk", "no"), ("finnish", "fi"), ("suomi", "fi"), ("icelandic", "is"), ("german", "de"), ("deutsch", "de"),
        ("french", "fr"), ("français", "fr"), ("francais", "fr"), ("spanish", "es"), ("español", "es"), ("espanol", "es"),
        ("italian", "it"), ("italiano", "it"), ("portuguese", "pt"), ("português", "pt"), ("dutch", "nl"), ("nederlands", "nl"),
        ("polish", "pl"), ("polski", "pl"), ("czech", "cs"), ("slovak", "sk"), ("hungarian", "hu"), ("romanian", "ro"),
        ("greek", "el"), ("turkish", "tr"), ("russian", "ru"), ("ukrainian", "uk"), ("bulgarian", "bg"), ("croatian", "hr"),
        ("arabic", "ar"), ("hebrew", "he"), ("hindi", "hi"), ("japanese", "ja"), ("korean", "ko"), ("chinese", "zh"),
        ("thai", "th"), ("vietnamese", "vi"),
    ];
    let w = word.to_lowercase();
    // Not languages: "sdh", "cc" and "hi" mark subtitles for the hard of hearing.
    if matches!(w.as_str(), "sdh" | "cc" | "hi" | "sub") {
        return None;
    }
    if (2..=3).contains(&w.len()) && w.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(w);
    }
    NAMES.iter().find(|(name, _)| *name == w).map(|(_, code)| code.to_string())
}

/// A subtitle whose name says `tag` besides the film's own name.
fn subtitle(p: &Path, tag: &str) -> Subtitle {
    let tag = tag.trim_matches(|c: char| ". _-()[]".contains(c));
    let lang = tag.split(|c: char| ". _-()[]".contains(c)).find_map(language_of);
    let label = if tag.is_empty() { "Subtitles".to_string() } else { tag.to_string() };
    Subtitle { path: p.to_string_lossy().into_owned(), label, lang }
}

/// The subtitles among `items` named after the video: `<stem>.srt`, `<stem>.<lang>.srt`,
/// `<stem> (English).vtt`, ... `longer`: names of other videos that extend this one's.
fn named_after(items: &[PathBuf], stem: &str, longer: &[String]) -> Vec<Subtitle> {
    let mut out = Vec::new();
    for p in items.iter().filter(|p| is_subtitle(p)) {
        let lower = lower_stem(p);
        let Some(rest) = lower.strip_prefix(stem) else { continue };
        // Another video's name that merely starts with the stem ("Filmen.srt" for "Film.mp4") has
        // no separator and is left out.
        let separated = rest.is_empty() || rest.starts_with(['.', ' ', '_', '-', '(', '[']);
        if !separated || longer.iter().any(|l| lower.starts_with(l.as_str())) {
            continue;
        }
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        // Lower-casing keeps the number of characters for all but a few letters.
        let tag: String = name.chars().skip(stem.chars().count()).collect();
        out.push(subtitle(p, &tag));
    }
    out
}

/// Every subtitle among `items`, for a folder that belongs to one video: `2_English.srt`, `da.srt`.
fn all_of(items: &[PathBuf]) -> Vec<Subtitle> {
    let named = |p: &&PathBuf| is_subtitle(p);
    items
        .iter()
        .filter(named)
        .map(|p| {
            let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            // The number in front only orders the files.
            let tag = name.trim_start_matches(|c: char| c.is_ascii_digit());
            let tag = if tag.starts_with(['_', '.', '-', ' ']) { tag } else { &name };
            subtitle(p, tag)
        })
        .collect()
}

/// The subtitles of `video`: files next to it named after it, and those in a `Subs` folder next
/// to it (named after it, in a folder named after it, or all of them when it is the only video).
pub fn find_subtitles(video: &Path) -> Result<Vec<Subtitle>, MediaError> {
    let dir = video.parent().unwrap_or_else(|| Path::new("."));
    let stem = lower_stem(video);
    let items = list_dir(dir)?;
    // Other videos here whose names extend this one's ("Film 2" next to "Film"): their subtitles
    // are theirs.
    let others: Vec<String> = items.iter().filter(|p| is_video(p)).map(|p| lower_stem(p)).filter(|s| *s != stem).collect();
    let longer: Vec<String> = others.iter().filter(|s| s.starts_with(&stem)).cloned().collect();
    let mut out = named_after(&items, &stem, &longer);
    let is_subs_dir = |p: &&PathBuf| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        SUBTITLE_DIRS.contains(&name.as_str()) && p.is_dir()
    };
    for subs in items.iter().filter(is_subs_dir) {
        // The subtitles next to the film are still offered when this folder can't be read.
        let inside = match list_dir(subs) {
            Ok(inside) => inside,
            Err(e) => {
                eprintln!("lumen: could not read {}: {e}", subs.display());
                continue;
            }
        };
        let own = |p: &&PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == stem) && p.is_dir();
        if let Some(own) = inside.iter().find(own) {
            match list_dir(own) {
                Ok(files) => out.extend(all_of(&files)),
                Err(e) => eprintln!("lumen: could not read {}: {e}", own.display()),
            }
        }
        out.extend(if others.is_empty() {
            // Named after the film or not: a name after it is no part of the label.
            let named = named_after(&inside, &stem, &[]);
            let rest: Vec<PathBuf> = inside.iter().filter(|p| !named.iter().any(|n| Path::new(&n.path) == p.as_path())).cloned().collect();
            named.into_iter().chain(all_of(&rest)).collect::<Vec<_>>()
        } else {
            named_after(&inside, &stem, &longer)
        });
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

/// `text` without the `{\\an8}` style overrides of ASS, which many SRT files carry too.
fn without_overrides(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{\\") {
        let Some(len) = rest[start..].find('}') else { break };
        out.push_str(&rest[..start]);
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

/// `h:mm:ss.cc` of an ASS event in milliseconds.
fn ass_time(s: &str) -> Option<u64> {
    let mut parts = s.trim().split(':');
    let (h, m, sec) = (parts.next()?.parse::<u64>().ok()?, parts.next()?.parse::<u64>().ok()?, parts.next()?.parse::<f64>().ok()?);
    (parts.next().is_none() && sec.is_finite() && sec >= 0.0).then(|| (h * 3600 + m * 60) * 1000 + (sec * 1000.0).round() as u64)
}

/// The text of an ASS event as a WebVTT cue: styling dropped except italics, line breaks kept.
/// `None` for a drawing (`{\\p1}`: vector shapes, not words).
fn ass_text(text: &str) -> Option<String> {
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut out = String::with_capacity(escaped.len());
    let mut italic = false;
    let mut rest = escaped.as_str();
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else { break };
        out.push_str(&rest[..start]);
        for tag in rest[start + 1..start + len].split('\\').skip(1) {
            let tag = tag.trim();
            if tag.strip_prefix('p').is_some_and(|n| n.parse::<u32>().is_ok_and(|n| n > 0)) {
                return None;
            }
            if (tag == "i1" && !italic) || (matches!(tag, "i0" | "i") && italic) {
                italic = !italic;
                out.push_str(if italic { "<i>" } else { "</i>" });
            }
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    if italic {
        out.push_str("</i>");
    }
    let out = out.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
    // An empty line would end the cue.
    let lines: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// ASS or SSA to WebVTT: the dialogue in time order, without its styling and placing.
pub fn ass_to_webvtt(text: &str) -> String {
    let mut in_events = false;
    let (mut start_col, mut end_col, mut text_col) = (1, 2, 9);
    let mut cues: Vec<(u64, u64, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_events = line.eq_ignore_ascii_case("[events]");
        } else if !in_events {
            continue;
        } else if let Some(format) = line.strip_prefix("Format:") {
            let cols: Vec<String> = format.split(',').map(|c| c.trim().to_ascii_lowercase()).collect();
            let col = |name: &str, or: usize| cols.iter().position(|c| c == name).unwrap_or(or);
            (start_col, end_col, text_col) = (col("start", 1), col("end", 2), col("text", 9));
        } else if let Some(event) = line.strip_prefix("Dialogue:") {
            // The text comes last and may hold commas itself.
            let cols: Vec<&str> = event.splitn(text_col + 1, ',').collect();
            let time = |i: usize| cols.get(i).copied().and_then(ass_time);
            let (Some(start), Some(end), Some(words)) = (time(start_col), time(end_col), cols.get(text_col)) else { continue };
            if let Some(words) = ass_text(words).filter(|_| end > start) {
                cues.push((start, end, words));
            }
        }
    }
    cues.sort_by_key(|c| (c.0, c.1));
    // Outlines and glows are often the same line several times over.
    cues.dedup();
    let stamp = |ms: u64| format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    let mut out = String::from("WEBVTT\n\n");
    for (start, end, words) in cues {
        out.push_str(&format!("{} --> {}\n{words}\n\n", stamp(start), stamp(end)));
    }
    out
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
            out.push_str(&without_overrides(l));
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// The WebVTT text of a subtitle file.
pub fn read_subtitles(path: &Path) -> Result<String, MediaError> {
    let ext = lower_ext(path);
    if !is_subtitle(path) || PICTURE_SUBTITLE_EXTS.contains(&ext.as_str()) {
        return Err(MediaError::Unsupported(format!("{ext} is not a text subtitle file")));
    }
    let md = std::fs::metadata(path)?;
    if md.len() > MAX_SUBTITLE_BYTES {
        return Err(MediaError::Unsupported("the subtitle file is too large".into()));
    }
    let text = decode_text(&std::fs::read(path)?);
    Ok(if matches!(ext.as_str(), "ass" | "ssa") { ass_to_webvtt(&text) } else { to_webvtt(&text) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_subtitles_are_found_but_not_read_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("Film.mkv");
        for name in ["Film.mkv", "Film.da.sup", "Film.idx", "Film.sub"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let found = find_subtitles(&film).unwrap();
        let names: Vec<_> = found.iter().map(|s| (s.label.as_str(), s.lang.as_deref())).collect();
        assert_eq!(names, [("da", Some("da")), ("Subtitles", None)]);
        assert!(matches!(read_subtitles(&dir.path().join("Film.da.sup")), Err(MediaError::Unsupported(_))));
    }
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
        assert_eq!(labels, vec![("da", Some("da")), ("English", Some("en")), ("Subtitles", None)]);
        // "Film 2.srt" belongs to "Film 2.mkv".
        let subs = find_subtitles(&dir.path().join("Film 2.mkv")).unwrap();
        assert_eq!(subs.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), vec!["Subtitles"]);
    }

    fn names(video: &Path) -> Vec<(String, Option<String>)> {
        find_subtitles(video).unwrap().into_iter().map(|s| (s.label, s.lang)).collect()
    }
    fn some(label: &str, lang: &str) -> (String, Option<String>) {
        (label.to_string(), Some(lang.to_string()))
    }

    #[test]
    fn finds_subtitles_in_a_subs_folder() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("Film.2024.mkv");
        fs::create_dir(dir.path().join("Subs")).unwrap();
        fs::write(&film, b"x").unwrap();
        for n in ["2_English.srt", "3_Danish.srt", "Film.2024.sv.ass", "readme.txt"] {
            fs::write(dir.path().join("Subs").join(n), b"x").unwrap();
        }
        assert_eq!(names(&film), vec![some("Danish", "da"), some("English", "en"), some("sv", "sv")]);
        // With a second film there, only the ones named after this one are certain to be its own.
        fs::write(dir.path().join("Other.mkv"), b"x").unwrap();
        assert_eq!(names(&film), vec![some("sv", "sv")]);
    }

    #[test]
    fn finds_an_episodes_folder_inside_subs() {
        let dir = tempfile::tempdir().unwrap();
        for e in ["Show.S01E01", "Show.S01E02"] {
            fs::write(dir.path().join(format!("{e}.mkv")), b"x").unwrap();
            fs::create_dir_all(dir.path().join("Subs").join(e)).unwrap();
        }
        fs::write(dir.path().join("Subs/Show.S01E01/2_English.srt"), b"x").unwrap();
        fs::write(dir.path().join("Subs/Show.S01E02/4_Danish.srt"), b"x").unwrap();
        assert_eq!(names(&dir.path().join("Show.S01E01.mkv")), vec![some("English", "en")]);
        assert_eq!(names(&dir.path().join("Show.S01E02.mkv")), vec![some("Danish", "da")]);
    }

    #[test]
    fn hearing_impaired_marks_are_not_languages() {
        assert_eq!(language_of("SDH"), None);
        assert_eq!(subtitle(Path::new("x.srt"), ".sdh.en").lang.as_deref(), Some("en"));
    }

    #[test]
    fn ass_becomes_webvtt() {
        let ass = "[Script Info]\nTitle: x\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:05.50,0:00:07.00,Default,,0,0,0,,{\\an8\\i1}Senere{\\i0}, ja\n\
            Comment: 0,0:00:00.00,0:00:09.00,Default,,0,0,0,,note\n\
            Dialogue: 0,0:00:01.00,0:00:02.25,Default,,0,0,0,,Hej\\Nmed <dig> & mig\n\
            Dialogue: 0,0:00:01.00,0:00:02.25,Default,,0,0,0,,Hej\\Nmed <dig> & mig\n\
            Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,{\\p1}m 0 0 l 10 10{\\p0}\n";
        assert_eq!(
            ass_to_webvtt(ass),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.250\nHej\nmed &lt;dig&gt; &amp; mig\n\n00:00:05.500 --> 00:00:07.000\n<i>Senere</i>, ja\n\n"
        );
    }

    #[test]
    fn srt_drops_ass_overrides() {
        assert_eq!(to_webvtt("1\n00:00:01,000 --> 00:00:02,000\n{\\an8}Hej {ok}\n"), "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHej {ok}\n\n");
    }

    #[test]
    fn lists_unfinished_films_still_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open_in_memory().unwrap();
        let add = |name: &str, position: f64, duration: f64| {
            let p = dir.path().join(name);
            fs::write(&p, b"film").unwrap();
            let md = fs::metadata(&p).unwrap();
            let path = p.to_string_lossy().into_owned();
            db.set_position(&path, md.len(), crate::scan::modified_ms(&md), position, duration).unwrap();
            // The order must not depend on the clock's step.
            db.conn.execute("UPDATE playback_positions SET updated_ms = (SELECT MAX(updated_ms) + 1 FROM playback_positions) WHERE path_key = ?1", [path.to_lowercase()]).unwrap();
            path
        };
        let list = || continue_watching(unfinished(&db).unwrap(), CONTINUE_LIMIT, Duration::from_secs(20)).into_iter().map(|c| c.name).collect::<Vec<_>>();
        let first = add("Første Film.mkv", 600.0, 7200.0);
        add("Clip.mp4", 60.0, 300.0);
        let gone = add("Gone.mkv", 600.0, 7200.0);
        let replaced = add("Replaced.mkv", 600.0, 7200.0);
        add("Second.mkv", 900.0, 5400.0);
        fs::remove_file(gone).unwrap();
        fs::write(replaced, b"another film").unwrap();
        // Newest first, named as on disk; clips, deleted and replaced files are left out.
        assert_eq!(list(), vec!["Second", "Første Film"]);
        db.forget_position(&first).unwrap();
        assert_eq!(list(), vec!["Second"]);
    }

    #[test]
    fn a_drive_that_does_not_answer_does_not_hold_up_the_list() {
        fn check(l: &LeftAt) -> Option<ContinueItem> {
            if l.path.starts_with("z:") {
                std::thread::sleep(Duration::from_secs(30));
            }
            (!l.path.contains("gone")).then(|| ContinueItem::new(Path::new(&l.path.to_uppercase()), l))
        }
        let row = |p: &str| LeftAt { path: p.into(), size: 1, modified_ms: 1, position: 600.0, duration: 7200.0 };
        let started = Instant::now();
        let list = continue_with(vec![row("z:\\film.mkv"), row("c:\\gone.mkv"), row("c:\\a.mkv")], 6, Duration::from_millis(500), check);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(list.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), vec!["z:\\film.mkv", "C:\\A.MKV"]);
    }
}
