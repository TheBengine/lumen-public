//! Renaming files by template, one or many at a time. A rename never replaces another file, and
//! a batch is applied in two phases (everything to a unique temp name, then to the final names)
//! so swaps and chains inside one folder never collide. A failed batch puts the files back.
//!
//! The plan of a running batch is written to disk first (`pending-rename.json` in Lumen's data
//! folder), so a crash or power cut between the phases is finished on the next start instead of
//! leaving files under temp names. Previews read only the fields the template uses, from a cache
//! keyed by path, size and modified time, on several threads; a newer preview stops an older one.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use lru::LruCache;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use super::transfer::{lookup, path_key};
use super::FileResult;
use crate::edit::output::{io_error, is_reserved_device, move_no_replace, FORBIDDEN};
use crate::error::MediaError;

const MAX_NAME_UNITS: usize = 255;
const MAX_TEMP_TRIES: u32 = 1000;
/// Longest piece of the original stem kept in a temp name, so the temp name stays a legal length.
const TEMP_STEM_CHARS: usize = 64;
const TEMP_SUFFIX: &str = ".lumen-ren";
/// 100 ns ticks between 1601-01-01 (FILETIME) and 1970-01-01.
const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
/// Files whose template fields are remembered (about 100 bytes each).
const INFO_CACHE: usize = 50_000;
/// Files per preview thread before another thread is worth starting.
const PER_THREAD: usize = 64;
/// Why a preview stopped early: a newer one started.
pub const SUPERSEDED: &str = "superseded by a newer preview";

/// A local date and time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stamp {
    pub y: i32,
    pub mo: u8,
    pub d: u8,
    pub h: u8,
    pub mi: u8,
    pub s: u8,
}

/// What the template fields are filled from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameInfo {
    pub stem: String,
    pub ext: String,
    pub date: Stamp,
    pub camera: Option<String>,
    pub size: Option<(u32, u32)>,
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenamePreview {
    pub from: String,
    pub to: String,
    pub error: Option<String>,
}

/// Which file fields a template reads (the name and folder come from the path alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Needs {
    /// `{date}` / `{time}` / `{camera}`: the EXIF block (or the modified time).
    pub exif: bool,
    /// `{size}`: the image header.
    pub size: bool,
}

/// One piece of a parsed template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Text(String),
    Name(Case),
    Nr(Option<usize>),
    Date,
    Time,
    /// `{date:YYYYMMDD-hhmmss}`: the date and time in the given format.
    DateAs(Vec<DatePart>),
    Camera,
    Size,
    /// `{w}` / `{h}`: picture width or height.
    Width,
    Height,
    Folder,
}

/// `{name}`, `{name:lower}`, `{name:upper}`, `{name:title}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Keep,
    Lower,
    Upper,
    Title,
}

/// A piece of a `{date:…}` format: YYYY YY MM DD hh mm ss, anything else as written.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DatePart {
    Year4,
    Year2,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Text(String),
}

fn date_format(spec: &str) -> Result<Vec<DatePart>, MediaError> {
    let mut out = Vec::new();
    let mut rest = spec;
    while !rest.is_empty() {
        let (part, n) = if rest.starts_with("YYYY") {
            (DatePart::Year4, 4)
        } else if rest.starts_with("YY") {
            (DatePart::Year2, 2)
        } else if rest.starts_with("MM") {
            (DatePart::Month, 2)
        } else if rest.starts_with("DD") {
            (DatePart::Day, 2)
        } else if rest.starts_with("hh") {
            (DatePart::Hour, 2)
        } else if rest.starts_with("mm") {
            (DatePart::Minute, 2)
        } else if rest.starts_with("ss") {
            (DatePart::Second, 2)
        } else {
            let c = rest.chars().next().expect("rest is not empty");
            match out.last_mut() {
                Some(DatePart::Text(t)) => t.push(c),
                _ => out.push(DatePart::Text(c.to_string())),
            }
            rest = &rest[c.len_utf8()..];
            continue;
        };
        out.push(part);
        rest = &rest[n..];
    }
    if !out.iter().any(|p| !matches!(p, DatePart::Text(_))) {
        return Err(unsupported(format!("{{date:{spec}}}: use YYYY, YY, MM, DD, hh, mm or ss")));
    }
    Ok(out)
}

/// "summer TRIP_2" → "Summer Trip_2": each word's first letter up, the rest down.
fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        start = c.is_whitespace() || c == '_' || c == '-' || c == '.';
    }
    out
}

fn unsupported(why: impl std::fmt::Display) -> MediaError {
    MediaError::Unsupported(format!("rename template: {why}"))
}

/// Splits a template into text and fields. `{{` and `}}` stand for literal braces.
fn parse(template: &str) -> Result<Vec<Token>, MediaError> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut chars = template.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' if chars.peek().map(|&(_, n)| n) == Some('{') => {
                chars.next();
                text.push('{');
            }
            '}' if chars.peek().map(|&(_, n)| n) == Some('}') => {
                chars.next();
                text.push('}');
            }
            '}' => return Err(unsupported("unexpected } (write }} for a brace in the name)")),
            '{' => {
                let rest = &template[i + 1..];
                let Some(end) = rest.find('}') else {
                    return Err(unsupported("unclosed { (write {{ for a brace in the name)"));
                };
                let body = &rest[..end];
                // Skip the field's characters and its closing brace.
                for _ in 0..body.chars().count() + 1 {
                    chars.next();
                }
                if !text.is_empty() {
                    out.push(Token::Text(std::mem::take(&mut text)));
                }
                out.push(match body {
                    "name" => Token::Name(Case::Keep),
                    "name:lower" => Token::Name(Case::Lower),
                    "name:upper" => Token::Name(Case::Upper),
                    "name:title" => Token::Name(Case::Title),
                    "nr" => Token::Nr(None),
                    "date" => Token::Date,
                    "time" => Token::Time,
                    "camera" => Token::Camera,
                    "size" => Token::Size,
                    "w" => Token::Width,
                    "h" => Token::Height,
                    "folder" => Token::Folder,
                    _ => {
                        if let Some(n) = body.strip_prefix("nr:") {
                            match n.parse::<usize>() {
                                Ok(width @ 1..=9) if n.len() == 1 => Token::Nr(Some(width)),
                                _ => return Err(unsupported(format!("{{{body}}}: the digit count must be 1 to 9"))),
                            }
                        } else if let Some(spec) = body.strip_prefix("date:") {
                            Token::DateAs(date_format(spec)?)
                        } else if body.starts_with("name:") {
                            return Err(unsupported(format!("{{{body}}}: use {{name:lower}}, {{name:upper}} or {{name:title}}")));
                        } else {
                            return Err(unsupported(format!("unknown field {{{body}}}")));
                        }
                    }
                });
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        out.push(Token::Text(text));
    }
    Ok(out)
}

/// The fields `template` reads from the files.
pub fn needs(template: &str) -> Result<Needs, MediaError> {
    Ok(needs_of(&parse(template)?))
}

fn needs_of(tokens: &[Token]) -> Needs {
    Needs {
        exif: tokens.iter().any(|t| matches!(t, Token::Date | Token::Time | Token::DateAs(_) | Token::Camera)),
        size: tokens.iter().any(|t| matches!(t, Token::Size | Token::Width | Token::Height)),
    }
}

/// `name` with its braces doubled, so a template made from a file's own name gives that name.
pub fn escape(name: &str) -> String {
    name.replace('{', "{{").replace('}', "}}")
}

/// Every field of a file (reads EXIF and the image header).
pub fn rename_info(path: &Path) -> RenameInfo {
    rename_info_for(path, Needs { exif: true, size: true })
}

/// The fields `needs` asks for; the others stay empty. Read once per file version (cached by
/// path, size and modified time).
pub fn rename_info_for(path: &Path, needs: Needs) -> RenameInfo {
    let text = |s: Option<&OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut info = RenameInfo {
        stem: text(path.file_stem()),
        ext: text(path.extension()),
        date: Stamp { y: 1970, mo: 1, d: 1, h: 0, mi: 0, s: 0 },
        camera: None,
        size: None,
        folder: text(path.parent().and_then(Path::file_name)),
    };
    if !needs.exif && !needs.size {
        return info;
    }
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                eprintln!("lumen: read {} for its name fields: {e}", path.display());
            }
            return info;
        }
    };
    let key = (path.to_string_lossy().to_lowercase(), meta.len(), meta.modified().ok());
    let cached = lock(info_cache()).get(&key).cloned().unwrap_or_default();
    let mut entry = cached.clone();
    if needs.exif && entry.exif.is_none() {
        let (date, camera) = read_exif(path);
        // Phone and camera videos carry their recording time; a copy's modified time is the copy's.
        let date = date.or_else(|| video_created(path).and_then(|t| local_stamp(t, path))).or_else(|| modified_stamp(&meta, path));
        entry.exif = Some((date, camera));
    }
    if needs.size && entry.size.is_none() {
        entry.size = Some(crate::edit::export::header_size(path));
    }
    if entry != cached {
        lock(info_cache()).put(key, entry.clone());
    }
    if let Some((date, camera)) = entry.exif {
        if let Some(d) = date {
            info.date = d;
        }
        info.camera = camera;
    }
    info.size = entry.size.flatten();
    info
}

/// The cached fields of one file version; `None` = not read yet.
#[derive(Debug, Clone, Default, PartialEq)]
struct CachedInfo {
    exif: Option<(Option<Stamp>, Option<String>)>,
    size: Option<Option<(u32, u32)>>,
}

type InfoKey = (String, u64, Option<SystemTime>);

fn info_cache() -> &'static Mutex<LruCache<InfoKey, CachedInfo>> {
    static CACHE: OnceLock<Mutex<LruCache<InfoKey, CachedInfo>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(INFO_CACHE).expect("non-zero cache size"))))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// DateTimeOriginal (camera local time, used as written) and the camera model.
fn read_exif(path: &Path) -> (Option<Stamp>, Option<String>) {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                eprintln!("lumen: open {} for EXIF: {e}", path.display());
            }
            return (None, None);
        }
    };
    let exif = match exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
        Ok(x) => x,
        // Audio, video and plain files have no EXIF; that is not an error.
        Err(exif::Error::NotFound(_) | exif::Error::InvalidFormat(_)) => return (None, None),
        Err(e) => {
            eprintln!("lumen: read EXIF from {}: {e}", path.display());
            return (None, None);
        }
    };
    let ascii = |tag| match &exif.get_field(tag, exif::In::PRIMARY)?.value {
        exif::Value::Ascii(parts) => parts.first().cloned(),
        _ => None,
    };
    let date = ascii(exif::Tag::DateTimeOriginal).and_then(|b| {
        let dt = exif::DateTime::from_ascii(&b).ok()?;
        let ok = (1..=12).contains(&dt.month) && (1..=31).contains(&dt.day) && dt.hour < 24 && dt.minute < 60 && dt.second < 61;
        ok.then_some(Stamp { y: dt.year as i32, mo: dt.month, d: dt.day, h: dt.hour, mi: dt.minute, s: dt.second })
    });
    let camera = ascii(exif::Tag::Model)
        .map(|b| String::from_utf8_lossy(&b).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string())
        .filter(|m| !m.is_empty());
    (date, camera)
}

/// The file's modified time in local time; failures are logged.
fn modified_stamp(meta: &std::fs::Metadata, path: &Path) -> Option<Stamp> {
    let modified = match meta.modified() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("lumen: modified time of {}: {e}", path.display());
            return None;
        }
    };
    let Some(ticks) = filetime_ticks(modified) else {
        eprintln!("lumen: modified time of {} is before 1970", path.display());
        return None;
    };
    local_stamp(ticks, path)
}

/// The local date and time now.
pub(crate) fn local_now() -> Option<Stamp> {
    filetime_ticks(SystemTime::now()).and_then(|t| local_stamp(t, Path::new("now")))
}

/// FILETIME ticks (UTC) as local time, with the offset in effect on that date.
fn local_stamp(ticks: u64, path: &Path) -> Option<Stamp> {
    let utc = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc_st, mut st) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // The offset in effect on the file's own date, not today's (FileTimeToLocalFileTime uses today's).
    // SAFETY: all pointers refer to live, properly sized structs.
    let converted = unsafe {
        FileTimeToSystemTime(&utc, &mut utc_st).and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut st))
    };
    if let Err(e) = converted {
        eprintln!("lumen: local time of {}: {e}", path.display());
        return None;
    }
    Some(Stamp {
        y: i32::from(st.wYear),
        mo: st.wMonth as u8,
        d: st.wDay as u8,
        h: st.wHour as u8,
        mi: st.wMinute as u8,
        s: st.wSecond as u8,
    })
}

/// Seconds from 1904-01-01 (QuickTime and MP4 times) to 1970-01-01.
const MP4_EPOCH_TO_UNIX: u64 = 2_082_844_800;
/// Boxes are read at most this deep into a file before giving up (a damaged size field).
const MAX_BOXES: usize = 4096;

/// The recording time of an MP4, MOV or 3GP file (the movie header's creation time, UTC), as
/// FILETIME ticks; None for other files, a zero time or a damaged file.
fn video_created(path: &Path) -> Option<u64> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if !matches!(ext.as_str(), "mp4" | "mov" | "m4v" | "3gp" | "3g2") {
        return None;
    }
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                eprintln!("lumen: open {} for its recording time: {e}", path.display());
            }
            return None;
        }
    };
    let len = f.metadata().ok()?.len();
    let secs = mvhd_created(&mut f, len)?;
    let unix = secs.checked_sub(MP4_EPOCH_TO_UNIX)?;
    Some(UNIX_EPOCH_TICKS + unix.checked_mul(10_000_000)?)
}

/// Finds `moov` → `mvhd` and returns its creation time in seconds since 1904 (0: unknown).
fn mvhd_created<R: std::io::Read + std::io::Seek>(r: &mut R, len: u64) -> Option<u64> {
    use std::io::SeekFrom;
    let (moov, moov_end) = find_box(r, 0, len, b"moov")?;
    let (mvhd, _) = find_box(r, moov, moov_end, b"mvhd")?;
    r.seek(SeekFrom::Start(mvhd)).ok()?;
    let mut head = [0u8; 12];
    r.read_exact(&mut head).ok()?;
    let secs = if head[0] == 1 {
        u64::from_be_bytes(head[4..12].try_into().ok()?)
    } else {
        u64::from(u32::from_be_bytes(head[4..8].try_into().ok()?))
    };
    (secs != 0).then_some(secs)
}

/// The content range (start, end) of the first box of type `kind` between `start` and `end`.
fn find_box<R: std::io::Read + std::io::Seek>(r: &mut R, mut at: u64, end: u64, kind: &[u8; 4]) -> Option<(u64, u64)> {
    use std::io::SeekFrom;
    for _ in 0..MAX_BOXES {
        if at.checked_add(8)? > end {
            return None;
        }
        r.seek(SeekFrom::Start(at)).ok()?;
        let mut h = [0u8; 8];
        r.read_exact(&mut h).ok()?;
        let mut size = u64::from(u32::from_be_bytes(h[0..4].try_into().ok()?));
        let mut header = 8;
        if size == 1 {
            let mut big = [0u8; 8];
            r.read_exact(&mut big).ok()?;
            size = u64::from_be_bytes(big);
            header = 16;
        } else if size == 0 {
            size = end - at;
        }
        if size < header || at.checked_add(size)? > end {
            return None;
        }
        if &h[4..8] == kind {
            return Some((at + header, at + size));
        }
        at += size;
    }
    None
}

fn filetime_ticks(t: SystemTime) -> Option<u64> {
    let d = t.duration_since(UNIX_EPOCH).ok()?;
    Some(UNIX_EPOCH_TICKS + d.as_secs() * 10_000_000 + u64::from(d.subsec_nanos() / 100))
}

/// Fills in the template for one file: `{name} {nr} {nr:N} {date} {time} {camera} {size} {folder}`,
/// `{name:lower|upper|title}`, `{date:YYYYMMDD-hhmmss}` (YYYY YY MM DD hh mm ss), `{w}` `{h}`,
/// with `{{` and `}}` for literal braces. The result is the sanitized stem plus the lowercased
/// extension.
pub fn expand(template: &str, info: &RenameInfo, nr: u32) -> Result<String, MediaError> {
    expand_tokens(&parse(template)?, info, nr)
}

fn expand_tokens(tokens: &[Token], info: &RenameInfo, nr: u32) -> Result<String, MediaError> {
    let mut out = String::new();
    let d = &info.date;
    for t in tokens {
        match t {
            Token::Text(s) => out.push_str(s),
            Token::Name(Case::Keep) => out.push_str(&info.stem),
            Token::Name(Case::Lower) => out.push_str(&info.stem.to_lowercase()),
            Token::Name(Case::Upper) => out.push_str(&info.stem.to_uppercase()),
            Token::Name(Case::Title) => out.push_str(&title_case(&info.stem)),
            Token::Nr(None) => out.push_str(&nr.to_string()),
            Token::Nr(Some(width)) => out.push_str(&format!("{nr:0width$}")),
            Token::Date => out.push_str(&format!("{:04}-{:02}-{:02}", d.y, d.mo, d.d)),
            Token::Time => out.push_str(&format!("{:02}-{:02}-{:02}", d.h, d.mi, d.s)),
            Token::DateAs(parts) => {
                for p in parts {
                    match p {
                        DatePart::Year4 => out.push_str(&format!("{:04}", d.y)),
                        DatePart::Year2 => out.push_str(&format!("{:02}", d.y.rem_euclid(100))),
                        DatePart::Month => out.push_str(&format!("{:02}", d.mo)),
                        DatePart::Day => out.push_str(&format!("{:02}", d.d)),
                        DatePart::Hour => out.push_str(&format!("{:02}", d.h)),
                        DatePart::Minute => out.push_str(&format!("{:02}", d.mi)),
                        DatePart::Second => out.push_str(&format!("{:02}", d.s)),
                        DatePart::Text(t) => out.push_str(t),
                    }
                }
            }
            Token::Width => {
                if let Some((w, _)) = info.size {
                    out.push_str(&w.to_string());
                }
            }
            Token::Height => {
                if let Some((_, h)) = info.size {
                    out.push_str(&h.to_string());
                }
            }
            Token::Camera => out.push_str(info.camera.as_deref().unwrap_or("")),
            Token::Size => {
                if let Some((w, h)) = info.size {
                    out.push_str(&format!("{w}x{h}"));
                }
            }
            Token::Folder => out.push_str(&info.folder),
        }
    }
    let stem = sanitize_stem(&out);
    if stem.is_empty() {
        return Err(unsupported("the name would be empty"));
    }
    let ext = info.ext.to_lowercase();
    Ok(if ext.is_empty() { stem } else { format!("{stem}.{ext}") })
}

/// Replaces `\ / : * ? " < > |` and control characters with `_`, then trims dots and spaces
/// from both ends.
pub fn sanitize_stem(s: &str) -> String {
    let replaced: String = s.chars().map(|c| if FORBIDDEN.contains(&c) || c.is_control() { '_' } else { c }).collect();
    replaced.trim_matches(|c| c == '.' || c == ' ').to_string()
}

/// Whether `name` is a whole file name Windows accepts and keeps as written: 1-255 UTF-16 units,
/// none of `\ / : * ? " < > |` or control characters, no leading or trailing space, no trailing
/// dot, not a reserved device name (with or without extension).
pub fn check_name(name: &str) -> Result<(), MediaError> {
    let bad = |why: &str| Err(MediaError::Unsupported(format!("file name {name:?}: {why}")));
    let units = name.encode_utf16().count();
    if units == 0 {
        return bad("is empty");
    }
    if units > MAX_NAME_UNITS {
        return bad("is longer than 255 characters");
    }
    if name.chars().any(|c| FORBIDDEN.contains(&c) || c.is_control()) {
        return bad(r#"must not contain \ / : * ? " < > | or control characters"#);
    }
    if name.starts_with(' ') || name.ends_with(' ') || name.ends_with('.') {
        return bad("must not start or end with a space, or end with a dot");
    }
    if is_reserved_device(name) {
        return bad("is a reserved Windows device name");
    }
    Ok(())
}

/// Case-insensitive identity of a path. A path that cannot be made absolute (an empty one) is
/// compared as written.
fn key(p: &Path) -> String {
    path_key(p).unwrap_or_else(|e| {
        eprintln!("lumen: could not resolve {}: {e}", p.display());
        p.to_string_lossy().to_lowercase()
    })
}

/// Bumped by every [`preview_latest`]: an older preview still running sees it and stops.
static PREVIEW_GENERATION: AtomicU64 = AtomicU64::new(0);

/// [`preview`] for the dialog: a newer call stops this one early with `SUPERSEDED`.
pub fn preview_latest(files: &[PathBuf], template: &str, start: u32) -> Result<Vec<RenamePreview>, MediaError> {
    let generation = PREVIEW_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let current = || PREVIEW_GENERATION.load(Ordering::SeqCst) == generation;
    preview_with(files, template, start, &current)
}

/// What each file would be called, and what stops it. The counter is `start` for the first file
/// and counts up in the order given.
pub fn preview(files: &[PathBuf], template: &str, start: u32) -> Vec<RenamePreview> {
    match preview_with(files, template, start, &|| true) {
        Ok(p) => p,
        // Only a superseded preview stops early, and this one never is.
        Err(e) => files
            .iter()
            .map(|f| RenamePreview { from: f.to_string_lossy().into_owned(), to: String::new(), error: Some(e.to_string()) })
            .collect(),
    }
}

/// One planned name per file (in parallel), or why it has none.
fn plan_names(
    files: &[PathBuf],
    template: &str,
    start: u32,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Result<PathBuf, String>>, MediaError> {
    let tokens = match parse(template) {
        Ok(t) => t,
        Err(e) => return Ok(files.iter().map(|_| Err(e.to_string())).collect()),
    };
    let needs = needs_of(&tokens);
    let one = |i: usize, from: &PathBuf| -> Result<PathBuf, String> {
        match lookup(from) {
            Ok(Some(m)) if m.is_dir() => return Err("is a folder".to_string()),
            Ok(Some(_)) => {}
            Ok(None) => return Err("file not found".to_string()),
            Err(e) => return Err(e.to_string()),
        }
        let info = rename_info_for(from, needs);
        let name = expand_tokens(&tokens, &info, start.saturating_add(i as u32)).map_err(|e| e.to_string())?;
        check_name(&name).map_err(|e| e.to_string())?;
        Ok(from.parent().unwrap_or_else(|| Path::new("")).join(name))
    };
    let threads = crate::edit::available_threads().max(1).min(files.len().div_ceil(PER_THREAD).max(1));
    let chunk = files.len().div_ceil(threads).max(1);
    let mut planned: Vec<Option<Result<PathBuf, String>>> = vec![None; files.len()];
    let stopped = std::thread::scope(|s| {
        let handles: Vec<_> = planned
            .chunks_mut(chunk)
            .zip(files.chunks(chunk))
            .enumerate()
            .map(|(c, (out, part))| {
                let one = &one;
                s.spawn(move || {
                    for (k, from) in part.iter().enumerate() {
                        if !current() {
                            return false;
                        }
                        out[k] = Some(one(c * chunk + k, from));
                    }
                    true
                })
            })
            .collect();
        let mut stopped = false;
        for h in handles {
            match h.join() {
                Ok(done) => stopped |= !done,
                Err(_) => eprintln!("lumen: a rename preview thread panicked"),
            }
        }
        stopped
    });
    if stopped || !current() {
        return Err(MediaError::Io(SUPERSEDED.into()));
    }
    Ok(planned.into_iter().map(|p| p.unwrap_or_else(|| Err("could not be read".to_string()))).collect())
}

fn preview_with(
    files: &[PathBuf],
    template: &str,
    start: u32,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<RenamePreview>, MediaError> {
    let planned = plan_names(files, template, start, current)?;

    let mut sources: HashMap<String, usize> = HashMap::new();
    for f in files {
        *sources.entry(key(f)).or_default() += 1;
    }
    let mut targets: HashMap<String, usize> = HashMap::new();
    let target_keys: Vec<Option<String>> = planned.iter().map(|p| p.as_ref().ok().map(|t| key(t))).collect();
    for k in target_keys.iter().flatten() {
        *targets.entry(k.clone()).or_default() += 1;
    }

    Ok(files
        .iter()
        .zip(&planned)
        .zip(&target_keys)
        .map(|((from, planned), target_key)| {
            let (to, error) = match (planned, target_key) {
                (Err(e), _) => (String::new(), Some(e.clone())),
                (Ok(to), Some(k)) => {
                    let error = if sources[&key(from)] > 1 {
                        Some("this file is listed more than once".to_string())
                    } else if targets[k] > 1 {
                        Some("another file in this batch gets the same name".to_string())
                    } else {
                        // Only a file of the batch may be in the way: it moves aside first.
                        match lookup(to) {
                            Ok(Some(_)) if !sources.contains_key(k) => {
                                Some(format!("a file named {} already exists", to.display()))
                            }
                            Ok(_) => None,
                            Err(e) => Some(e.to_string()),
                        }
                    };
                    (to.to_string_lossy().into_owned(), error)
                }
                (Ok(_), None) => unreachable!("every planned name has a key"),
            };
            RenamePreview { from: from.to_string_lossy().into_owned(), to, error }
        })
        .collect())
}

/// Where the plan of a running batch rename is written (set once at start-up).
static PENDING_FILE: OnceLock<PathBuf> = OnceLock::new();

/// Uses `path` for the plans of batch renames from now on, and first finishes a batch a crash
/// interrupted there. Returns what the recovery did.
pub fn init_pending(path: PathBuf) -> Vec<String> {
    let report = recover_pending(&path);
    if PENDING_FILE.set(path).is_err() {
        eprintln!("lumen: the rename plan file was already set");
    }
    report
}

/// Renames the files by template. Refuses when any preview has an error. Files whose name is
/// already right are reported `Skipped`. `on_moved(old, new)` runs for each renamed file after
/// the whole batch succeeded.
pub fn apply(
    files: &[PathBuf],
    template: &str,
    start: u32,
    on_moved: &dyn Fn(&Path, &Path),
) -> Result<Vec<FileResult>, MediaError> {
    let previews = preview(files, template, start);
    if let Some(p) = previews.iter().find(|p| p.error.is_some()) {
        let why = p.error.as_deref().unwrap_or_default();
        return Err(MediaError::Unsupported(format!("cannot rename {}: {why}", p.from)));
    }
    let same_name = |from: &Path, to: &Path| from.file_name() == to.file_name();
    let pairs: Vec<(PathBuf, PathBuf)> = previews.iter().map(|p| (PathBuf::from(&p.from), PathBuf::from(&p.to))).collect();
    let moving: Vec<(PathBuf, PathBuf)> = pairs.iter().filter(|(f, t)| !same_name(f, t)).cloned().collect();
    run_plan(&moving, PENDING_FILE.get().map(PathBuf::as_path), &|| {})?;
    for (from, to) in &moving {
        on_moved(from, to);
    }
    Ok(pairs
        .iter()
        .map(|(from, to)| {
            let from_s = from.to_string_lossy().into_owned();
            if same_name(from, to) {
                FileResult::skipped(from_s)
            } else {
                FileResult::Done { from: from_s, to: to.to_string_lossy().into_owned() }
            }
        })
        .collect())
}

/// Renames one file or folder to `new_name` in its folder. An existing item of that name is a
/// `Conflict` and stays untouched. A change of case only goes through a temp name.
pub fn rename_one(path: &Path, new_name: &str, on_moved: &dyn Fn(&Path, &Path)) -> Result<FileResult, MediaError> {
    check_name(new_name)?;
    if lookup(path)?.is_none() {
        return Err(MediaError::NotFound(format!("{} not found", path.display())));
    }
    let from = path.to_string_lossy().into_owned();
    if path.file_name() == Some(OsStr::new(new_name)) {
        return Ok(FileResult::skipped(from));
    }
    let to = path.parent().unwrap_or_else(|| Path::new("")).join(new_name);
    if key(path) != key(&to) {
        match move_no_replace(path, &to) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                return Ok(FileResult::Conflict { from, existing: to.to_string_lossy().into_owned() })
            }
            Err(e) => return Err(io_error(e, "rename", path)),
        }
    } else {
        let tmp = move_to_temp(path)?;
        if let Err(e) = move_no_replace(&tmp, &to) {
            let cause = io_error(e, "rename", path);
            return Err(match move_no_replace(&tmp, path) {
                Ok(()) => cause,
                Err(back) => {
                    eprintln!("lumen: could not put {} back from {}: {back}", path.display(), tmp.display());
                    MediaError::Io(format!("{cause}; {} is stuck at {}", path.display(), tmp.display()))
                }
            });
        }
    }
    on_moved(path, &to);
    Ok(FileResult::Done { from, to: to.to_string_lossy().into_owned() })
}

/// One file in flight: where it started, where it is now, where it is going.
struct Item {
    orig: PathBuf,
    at: PathBuf,
    to: PathBuf,
    placed: bool,
}

/// One entry of the plan on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PlanEntry {
    orig: PathBuf,
    temp: PathBuf,
    to: PathBuf,
}

/// A free `.<stem>.<n>.<ext>.lumen-ren` next to `path` that `taken` does not hold yet.
fn free_temp(path: &Path, taken: &mut HashSet<String>) -> Result<PathBuf, MediaError> {
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    let stem: String = path.file_stem().unwrap_or_default().to_string_lossy().chars().take(TEMP_STEM_CHARS).collect();
    let ext: String = path.extension().map(|e| format!(".{}", e.to_string_lossy().chars().take(16).collect::<String>())).unwrap_or_default();
    for n in 0..MAX_TEMP_TRIES {
        let tmp = dir.join(format!(".{stem}.{n}{ext}{TEMP_SUFFIX}"));
        if lookup(&tmp)?.is_none() && taken.insert(key(&tmp)) {
            return Ok(tmp);
        }
    }
    Err(MediaError::Io(format!("no free temporary name next to {}", path.display())))
}

/// Writes the plan durably (flushed) before any file moves.
fn write_plan(file: &Path, plan: &[PlanEntry]) -> Result<(), MediaError> {
    let json = serde_json::to_vec(plan).map_err(|e| MediaError::Io(format!("rename plan: {e}")))?;
    let fail = |e: std::io::Error| io_error(e, "write the rename plan", file);
    let mut f = File::create(file).map_err(fail)?;
    f.write_all(&json).map_err(fail)?;
    f.sync_all().map_err(fail)
}

fn remove_plan(file: Option<&Path>) {
    if let Some(f) = file {
        if let Err(e) = std::fs::remove_file(f) {
            if e.kind() != ErrorKind::NotFound {
                eprintln!("lumen: could not remove the rename plan {}: {e}", f.display());
            }
        }
    }
}

/// Moves every file to a temp name, then every file to its final name. Any failure moves the
/// files back. With `plan_file`, the plan is on disk while the files move. `between` runs after
/// the first phase (a seam for tests).
fn run_plan(plan: &[(PathBuf, PathBuf)], plan_file: Option<&Path>, between: &dyn Fn()) -> Result<(), MediaError> {
    if plan.is_empty() {
        return Ok(());
    }
    let mut taken = HashSet::new();
    let mut entries = Vec::with_capacity(plan.len());
    for (from, to) in plan {
        entries.push(PlanEntry { orig: from.clone(), temp: free_temp(from, &mut taken)?, to: to.clone() });
    }
    if let Some(f) = plan_file {
        write_plan(f, &entries)?;
    }
    let result = run_entries(&entries, between);
    remove_plan(plan_file);
    result
}

fn run_entries(entries: &[PlanEntry], between: &dyn Fn()) -> Result<(), MediaError> {
    let mut items: Vec<Item> = Vec::with_capacity(entries.len());
    for e in entries {
        match move_no_replace(&e.orig, &e.temp) {
            Ok(()) => items.push(Item { orig: e.orig.clone(), at: e.temp.clone(), to: e.to.clone(), placed: false }),
            Err(err) => return Err(roll_back(&mut items, io_error(err, "rename", &e.orig))),
        }
    }
    between();
    for i in 0..items.len() {
        match move_no_replace(&items[i].at, &items[i].to) {
            Ok(()) => {
                items[i].at = items[i].to.clone();
                items[i].placed = true;
            }
            Err(e) => {
                let cause = io_error(e, "rename", &items[i].orig);
                return Err(roll_back(&mut items, cause));
            }
        }
    }
    Ok(())
}

/// Finishes a batch rename a crash interrupted: every file still under its temp name goes to its
/// final name, or back to its original name when the final one is taken. Returns one line per
/// file it could not place. The plan file is removed afterwards.
pub fn recover_pending(file: &Path) -> Vec<String> {
    let raw = match std::fs::read(file) {
        Ok(r) => r,
        Err(e) if e.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("lumen: could not read the rename plan {}: {e}", file.display());
            return Vec::new();
        }
    };
    let plan: Vec<PlanEntry> = match serde_json::from_slice(&raw) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lumen: ignoring an unreadable rename plan {}: {e}", file.display());
            remove_plan(Some(file));
            return Vec::new();
        }
    };
    let mut stuck = Vec::new();
    for e in &plan {
        if lookup(&e.temp).ok().flatten().is_none() {
            continue;
        }
        let placed = move_no_replace(&e.temp, &e.to).or_else(|_| move_no_replace(&e.temp, &e.orig));
        match placed {
            Ok(()) => eprintln!("lumen: finished an interrupted rename of {}", e.orig.display()),
            Err(err) => {
                let line = format!("{} is at {} ({err})", e.orig.display(), e.temp.display());
                eprintln!("lumen: could not finish an interrupted rename: {line}");
                stuck.push(line);
            }
        }
    }
    remove_plan(Some(file));
    stuck
}

/// Puts every file back at its original name: first the ones already at their final name go to
/// temp names (their final names may be another file's original), then all go home. Returns
/// `cause`, with the files that could not be put back named in it.
fn roll_back(items: &mut [Item], cause: MediaError) -> MediaError {
    for item in items.iter_mut().filter(|i| i.placed) {
        match move_to_temp(&item.at) {
            Ok(tmp) => {
                item.at = tmp;
                item.placed = false;
            }
            Err(e) => eprintln!("lumen: rollback: could not move {} aside: {e}", item.at.display()),
        }
    }
    let mut stuck = Vec::new();
    for item in items.iter_mut().rev() {
        if item.at == item.orig {
            continue;
        }
        if let Err(e) = move_no_replace(&item.at, &item.orig) {
            eprintln!("lumen: rollback: could not put {} back from {}: {e}", item.orig.display(), item.at.display());
            stuck.push(format!("{} is stuck at {}", item.orig.display(), item.at.display()));
        }
    }
    if stuck.is_empty() {
        cause
    } else {
        MediaError::Io(format!("{cause}; could not put every file back: {}", stuck.join("; ")))
    }
}

/// Renames `path` to a free `.<stem>.<n>.<ext>.lumen-ren` in its folder, without replacing anything.
pub(super) fn move_to_temp(path: &Path) -> Result<PathBuf, MediaError> {
    let mut taken = HashSet::new();
    for _ in 0..MAX_TEMP_TRIES {
        let tmp = free_temp(path, &mut taken)?;
        match move_no_replace(path, &tmp) {
            Ok(()) => return Ok(tmp),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_error(e, "rename", path)),
        }
    }
    Err(MediaError::Io(format!("no free temporary name next to {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;

    fn put(dir: &Path, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        fs::write(&p, body).unwrap();
        p
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn no_moves(_: &Path, _: &Path) {}

    /// A little-endian TIFF block with Model and, in the Exif IFD, DateTimeOriginal.
    fn exif_tiff(model: &str, dto: &str) -> Vec<u8> {
        assert_eq!(dto.len(), 19);
        let mut model_bytes = model.as_bytes().to_vec();
        model_bytes.push(0);
        while model_bytes.len() % 2 == 1 {
            model_bytes.push(0);
        }
        let exif_ifd = 38 + model_bytes.len() as u32;
        let mut v = b"II*\0".to_vec();
        v.extend(8u32.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        // Model: ASCII, count includes the NUL, value stored at offset 38.
        v.extend(0x0110u16.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend((model.len() as u32 + 1).to_le_bytes());
        v.extend(38u32.to_le_bytes());
        // Pointer to the Exif IFD.
        v.extend(0x8769u16.to_le_bytes());
        v.extend(4u16.to_le_bytes());
        v.extend(1u32.to_le_bytes());
        v.extend(exif_ifd.to_le_bytes());
        v.extend(0u32.to_le_bytes());
        v.extend(&model_bytes);
        assert_eq!(v.len() as u32, exif_ifd);
        v.extend(1u16.to_le_bytes());
        v.extend(0x9003u16.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend(20u32.to_le_bytes());
        v.extend((exif_ifd + 18).to_le_bytes());
        v.extend(0u32.to_le_bytes());
        v.extend(dto.as_bytes());
        v.push(0);
        v
    }

    fn write_jpeg_with_exif(path: &Path, w: u32, h: u32, model: &str, dto: &str) {
        use img_parts::jpeg::Jpeg;
        use img_parts::{Bytes, ImageEXIF};
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([10, 20, 30]));
        let mut plain = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut plain), image::ImageFormat::Jpeg).unwrap();
        let mut jpeg = Jpeg::from_bytes(Bytes::from(plain)).unwrap();
        jpeg.set_exif(Some(Bytes::from(exif_tiff(model, dto))));
        let mut out = Vec::new();
        jpeg.encoder().write_to(&mut out).unwrap();
        fs::write(path, out).unwrap();
    }

    fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    #[test]
    fn fields_expand() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("trip").join("IMG_1.JPG");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        write_jpeg_with_exif(&p, 17, 9, "Test Cam", "2024:03:15 14:30:05");
        let info = rename_info(&p);
        assert_eq!(info.stem, "IMG_1");
        assert_eq!(info.ext, "JPG");
        assert_eq!(info.date, Stamp { y: 2024, mo: 3, d: 15, h: 14, mi: 30, s: 5 });
        assert_eq!(info.camera.as_deref(), Some("Test Cam"));
        assert_eq!(info.size, Some((17, 9)));
        assert_eq!(info.folder, "trip");
        assert_eq!(
            expand("{name} {date} {time} {nr:3} {camera} {size} {folder}", &info, 7).unwrap(),
            "IMG_1 2024-03-15 14-30-05 007 Test Cam 17x9 trip.jpg"
        );
        assert_eq!(expand("{nr}-{nr:2}", &info, 1234).unwrap(), "1234-1234.jpg");
        assert_eq!(expand("{nr:2}", &info, 5).unwrap(), "05.jpg");
        assert!(matches!(expand("{bogus}", &info, 1), Err(MediaError::Unsupported(m)) if m.contains("bogus")));
        assert!(matches!(expand("a{name", &info, 1), Err(MediaError::Unsupported(m)) if m.contains('{')));
        assert!(matches!(expand("a}", &info, 1), Err(MediaError::Unsupported(_))));
        assert!(matches!(expand("{nr:0}", &info, 1), Err(MediaError::Unsupported(_))));
        assert!(matches!(expand("{nr:10}", &info, 1), Err(MediaError::Unsupported(_))));
        assert!(matches!(expand("{nr:x}", &info, 1), Err(MediaError::Unsupported(_))));
        // Nothing left of the stem.
        assert!(matches!(expand(" . ", &info, 1), Err(MediaError::Unsupported(_))));
        // Unknown camera and size are empty.
        let bare = RenameInfo { camera: None, size: None, ..info };
        assert_eq!(expand("a{camera}{size}b", &bare, 1).unwrap(), "ab.jpg");
    }

    #[test]
    fn formats_cases_and_picture_sides() {
        let info = RenameInfo {
            stem: "summer TRIP_2".into(),
            ext: "JPG".into(),
            date: Stamp { y: 2024, mo: 3, d: 5, h: 9, mi: 7, s: 1 },
            camera: None,
            size: Some((4000, 3000)),
            folder: "x".into(),
        };
        assert_eq!(expand("{date:YYYYMMDD-hhmmss}", &info, 1).unwrap(), "20240305-090701.jpg");
        assert_eq!(expand("{date:YY.MM.DD} {name}", &info, 1).unwrap(), "24.03.05 summer TRIP_2.jpg");
        assert_eq!(expand("{name:lower}", &info, 1).unwrap(), "summer trip_2.jpg");
        assert_eq!(expand("{name:upper}", &info, 1).unwrap(), "SUMMER TRIP_2.jpg");
        assert_eq!(expand("{name:title}", &info, 1).unwrap(), "Summer Trip_2.jpg");
        assert_eq!(expand("{w}x{h}", &info, 1).unwrap(), "4000x3000.jpg");
        assert!(matches!(expand("{date:}", &info, 1), Err(MediaError::Unsupported(_))));
        assert!(matches!(expand("{date:abc}", &info, 1), Err(MediaError::Unsupported(_))));
        assert!(matches!(expand("{name:shout}", &info, 1), Err(MediaError::Unsupported(m)) if m.contains("lower")));
        assert_eq!(needs("{date:YYYY}").unwrap(), Needs { exif: true, size: false });
        assert_eq!(needs("{w}").unwrap(), Needs { exif: false, size: true });
        assert_eq!(needs("{name:lower}").unwrap(), Needs::default());
    }

    /// A minimal MP4: ftyp, then moov holding mvhd (version 0 or 1) with `secs` since 1904.
    fn mp4(secs: u64, v1: bool) -> Vec<u8> {
        let mut mvhd = Vec::new();
        if v1 {
            mvhd.extend_from_slice(&[1, 0, 0, 0]);
            mvhd.extend_from_slice(&secs.to_be_bytes());
            mvhd.extend_from_slice(&secs.to_be_bytes());
        } else {
            mvhd.extend_from_slice(&[0, 0, 0, 0]);
            mvhd.extend_from_slice(&(secs as u32).to_be_bytes());
            mvhd.extend_from_slice(&(secs as u32).to_be_bytes());
        }
        mvhd.extend_from_slice(&[0u8; 80]);
        let boxed = |kind: &[u8; 4], body: &[u8]| {
            let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            b.extend_from_slice(kind);
            b.extend_from_slice(body);
            b
        };
        let mut out = boxed(b"ftyp", b"isom\0\0\0\0");
        out.extend(boxed(b"mdat", &[0u8; 32]));
        out.extend(boxed(b"moov", &[boxed(b"trak", &[0u8; 4]), boxed(b"mvhd", &mvhd)].concat()));
        out
    }

    #[test]
    fn videos_are_dated_by_their_recording_time() {
        let tmp = tempfile::tempdir().unwrap();
        // 2023-07-14 12:00:00 UTC.
        let unix = 1_689_336_000u64;
        for v1 in [false, true] {
            let p = tmp.path().join(if v1 { "b.mov" } else { "a.mp4" });
            fs::write(&p, mp4(unix + MP4_EPOCH_TO_UNIX, v1)).unwrap();
            let ticks = video_created(&p).unwrap();
            assert_eq!(ticks, UNIX_EPOCH_TICKS + unix * 10_000_000);
            let info = rename_info_for(&p, Needs { exif: true, size: false });
            assert_eq!((info.date.y, info.date.mo), (2023, 7));
        }
        // No recording time: the modified time.
        let zero = tmp.path().join("c.mp4");
        fs::write(&zero, mp4(0, false)).unwrap();
        assert_eq!(video_created(&zero), None);
        // Not a movie, or damaged.
        let junk = tmp.path().join("d.mp4");
        fs::write(&junk, [0xffu8; 64]).unwrap();
        assert_eq!(video_created(&junk), None);
        assert_eq!(video_created(&tmp.path().join("e.jpg")), None);
    }

    #[test]
    fn date_falls_back_to_modified() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255])).save(&p).unwrap();
        // 2021-06-15 12:00:00 UTC.
        let utc_secs = days_from_civil(2021, 6, 15) * 86_400 + 12 * 3600;
        let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(utc_secs as u64)).unwrap();
        drop(f);
        let d = rename_info(&p).date;
        let local = days_from_civil(d.y as i64, d.mo as i64, d.d as i64) * 86_400
            + d.h as i64 * 3600
            + d.mi as i64 * 60
            + d.s as i64;
        let offset = local - utc_secs;
        assert!((-12 * 3600..=14 * 3600).contains(&offset), "offset {offset}s from UTC: {d:?}");
        assert_eq!(offset % 900, 0, "offset {offset}s is not a whole quarter hour");
        // A bogus EXIF date does not win over the file time.
        let q = tmp.path().join("b.jpg");
        write_jpeg_with_exif(&q, 4, 4, "M", "0000:00:00 00:00:00");
        assert_ne!(rename_info(&q).date.y, 0);
    }

    #[test]
    fn modified_time_uses_the_offset_of_its_own_date() {
        use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
        let tmp = tempfile::tempdir().unwrap();
        // Midwinter and midsummer, so a zone with daylight saving has both offsets.
        for (y, mo, d) in [(2021u16, 1u16, 15u16), (2021, 7, 15), (2019, 1, 15), (2019, 7, 15)] {
            let p = tmp.path().join(format!("{y}-{mo}.png"));
            fs::write(&p, "x").unwrap();
            let utc_secs = days_from_civil(y as i64, mo as i64, d as i64) * 86_400 + 12 * 3600;
            let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(utc_secs as u64)).unwrap();
            drop(f);
            let utc = SYSTEMTIME { wYear: y, wMonth: mo, wDay: d, wHour: 12, ..Default::default() };
            let mut local = SYSTEMTIME::default();
            // SAFETY: both pointers refer to live SYSTEMTIMEs.
            unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut local) }.unwrap();
            let want = Stamp {
                y: local.wYear as i32,
                mo: local.wMonth as u8,
                d: local.wDay as u8,
                h: local.wHour as u8,
                mi: local.wMinute as u8,
                s: local.wSecond as u8,
            };
            assert_eq!(rename_info(&p).date, want, "{y}-{mo}");
        }
    }

    #[test]
    fn same_template_in_different_folders_is_not_a_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(&tmp.path().join("A"), "x.jpg", "a");
        let b = put(&tmp.path().join("B"), "y.jpg", "b");
        let p = preview(&[a.clone(), b.clone()], "same", 1);
        assert!(p.iter().all(|x| x.error.is_none()), "{p:?}");
        apply(&[a, b], "same", 1, &no_moves).unwrap();
        assert_eq!(names(&tmp.path().join("A")), ["same.jpg"]);
        assert_eq!(names(&tmp.path().join("B")), ["same.jpg"]);
    }

    #[test]
    fn sanitizes_and_rejects() {
        assert_eq!(sanitize_stem("a:b?"), "a_b_");
        assert_eq!(sanitize_stem(r#"\/:*?"<>|"#), "_________");
        assert_eq!(sanitize_stem("a\u{1}b\tc"), "a_b_c");
        assert_eq!(sanitize_stem("  .x. "), "x");
        assert_eq!(sanitize_stem(" . "), "");
        assert_eq!(sanitize_stem("a b"), "a b");
        assert!(check_name("photo.jpg").is_ok());
        assert!(check_name("a b (2).jpg").is_ok());
        assert!(check_name(&format!("{}.jpg", "a".repeat(251))).is_ok());
        for bad in [
            "", "CON", "con.txt", "Nul.JPG", "COM1", "lpt9.png", "a:b", "a?.jpg", "x.", "x ", ".", "..", "a\u{7}b",
            "a/b", &"a".repeat(256),
        ] {
            assert!(matches!(check_name(bad), Err(MediaError::Unsupported(_))), "{bad:?}");
        }
        assert!(check_name("CONSOLE.jpg").is_ok());
        assert!(check_name("COM10").is_ok());
    }

    #[test]
    fn duplicates_in_batch_flagged() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        let b = put(tmp.path(), "b.JPG", "b");
        let c = put(tmp.path(), "c.png", "c");
        let p = preview(&[a.clone(), b.clone(), c.clone()], "X", 1);
        assert!(p[0].error.as_deref().is_some_and(|e| e.contains("same name")), "{p:?}");
        assert!(p[1].error.is_some(), "{p:?}");
        assert_eq!(p[2].error, None);
        assert_eq!(p[2].to, s(&tmp.path().join("X.png")));
        let p = preview(&[a.clone(), b.clone()], "{nr:1}", 1);
        assert!(p.iter().all(|x| x.error.is_none()), "{p:?}");
        let p = preview(&[a, b.clone()], "{name}", 1);
        assert!(p.iter().all(|x| x.error.is_none()), "{p:?}");
        // The same file listed twice.
        let p = preview(&[b.clone(), b], "q{nr:1}", 1);
        assert!(p.iter().all(|x| x.error.is_some()), "{p:?}");
    }

    #[test]
    fn preview_flags_clashes_and_bad_names() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        put(tmp.path(), "taken.jpg", "t");
        let gone = tmp.path().join("gone.jpg");
        let p = preview(std::slice::from_ref(&a), "taken", 1);
        assert!(p[0].error.as_deref().is_some_and(|e| e.contains("already exists")), "{p:?}");
        let p = preview(std::slice::from_ref(&a), "CON", 1);
        assert!(p[0].error.is_some(), "{p:?}");
        let p = preview(std::slice::from_ref(&a), "{wat}", 1);
        assert!(p[0].error.as_deref().is_some_and(|e| e.contains("wat")), "{p:?}");
        let p = preview(&[gone], "x", 1);
        assert!(p[0].error.is_some(), "{p:?}");
        let p = preview(&[tmp.path().to_path_buf()], "x", 1);
        assert!(p[0].error.is_some(), "{p:?}");
        // A name that is already right is fine, and so is a case-only change.
        let p = preview(std::slice::from_ref(&a), "a", 1);
        assert_eq!(p[0].error, None);
        let p = preview(std::slice::from_ref(&a), "A", 1);
        assert_eq!(p[0].error, None);
        // An overlong name.
        let p = preview(std::slice::from_ref(&a), &"z".repeat(300), 1);
        assert!(p[0].error.is_some(), "{p:?}");
    }

    #[test]
    fn swap_names_in_one_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let two = put(tmp.path(), "2.jpg", "two");
        let one = put(tmp.path(), "1.jpg", "one");
        let moved = RefCell::new(Vec::new());
        let on_moved = |a: &Path, b: &Path| moved.borrow_mut().push((a.to_path_buf(), b.to_path_buf()));
        let r = apply(&[two.clone(), one.clone()], "{nr}", 1, &on_moved).unwrap();
        assert_eq!(r[0], FileResult::Done { from: s(&two), to: s(&one) });
        assert_eq!(r[1], FileResult::Done { from: s(&one), to: s(&two) });
        assert_eq!(fs::read_to_string(&one).unwrap(), "two");
        assert_eq!(fs::read_to_string(&two).unwrap(), "one");
        assert_eq!(names(tmp.path()), ["1.jpg", "2.jpg"]);
        assert_eq!(*moved.borrow(), [(two.clone(), one.clone()), (one, two)]);
    }

    #[test]
    fn chain_in_one_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b, c) = (put(tmp.path(), "1.jpg", "a"), put(tmp.path(), "2.jpg", "b"), put(tmp.path(), "3.jpg", "c"));
        // Shift by one: 1->2, 2->3, 3->4.
        apply(&[a, b, c], "{nr}", 2, &no_moves).unwrap();
        assert_eq!(names(tmp.path()), ["2.jpg", "3.jpg", "4.jpg"]);
        assert_eq!(fs::read_to_string(tmp.path().join("2.jpg")).unwrap(), "a");
        assert_eq!(fs::read_to_string(tmp.path().join("4.jpg")).unwrap(), "c");
    }

    #[test]
    fn unchanged_names_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (put(tmp.path(), "a.jpg", "a"), put(tmp.path(), "b.jpg", "b"));
        let moved = RefCell::new(0);
        let on_moved = |_: &Path, _: &Path| *moved.borrow_mut() += 1;
        let r = apply(&[a.clone(), b.clone()], "{name}", 1, &on_moved).unwrap();
        assert_eq!(r, [FileResult::skipped(s(&a)), FileResult::skipped(s(&b))]);
        assert_eq!(*moved.borrow(), 0);
        assert_eq!(names(tmp.path()), ["a.jpg", "b.jpg"]);
    }

    #[test]
    fn apply_refuses_when_any_preview_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (put(tmp.path(), "a.jpg", "a"), put(tmp.path(), "b.jpg", "b"));
        assert!(matches!(apply(&[a, b], "same", 1, &no_moves), Err(MediaError::Unsupported(_))));
        assert_eq!(names(tmp.path()), ["a.jpg", "b.jpg"]);
    }

    #[test]
    fn never_replaces_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        put(tmp.path(), "n1.jpg", "precious");
        assert!(apply(&[a], "n{nr}", 1, &no_moves).is_err());
        assert_eq!(fs::read_to_string(tmp.path().join("n1.jpg")).unwrap(), "precious");
        assert_eq!(names(tmp.path()), ["a.jpg", "n1.jpg"]);
    }

    #[test]
    fn rollback_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        let b = put(tmp.path(), "b.jpg", "b");
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&b).unwrap();
        let moved = RefCell::new(0);
        let on_moved = |_: &Path, _: &Path| *moved.borrow_mut() += 1;
        let e = apply(&[a.clone(), b.clone()], "x{nr}", 1, &on_moved).unwrap_err();
        assert!(matches!(e, MediaError::InUse(_)), "{e:?}");
        drop(lock);
        assert_eq!(fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        assert_eq!(names(tmp.path()), ["a.jpg", "b.jpg"]);
        assert_eq!(*moved.borrow(), 0);
    }

    #[test]
    fn rollback_after_a_name_is_taken_between_the_phases() {
        let tmp = tempfile::tempdir().unwrap();
        // A swap plus a third file whose target gets taken by a stranger.
        let two = put(tmp.path(), "2.jpg", "two");
        let one = put(tmp.path(), "1.jpg", "one");
        let three = put(tmp.path(), "3.jpg", "three");
        let plan = vec![
            (two.clone(), one.clone()),
            (one.clone(), two.clone()),
            (three.clone(), tmp.path().join("9.jpg")),
        ];
        let stranger = || fs::write(tmp.path().join("9.jpg"), "stranger").unwrap();
        let e = run_plan(&plan, None, &stranger).unwrap_err();
        assert!(matches!(e, MediaError::Io(_)), "{e:?}");
        assert_eq!(fs::read_to_string(&one).unwrap(), "one");
        assert_eq!(fs::read_to_string(&two).unwrap(), "two");
        assert_eq!(fs::read_to_string(&three).unwrap(), "three");
        assert_eq!(fs::read_to_string(tmp.path().join("9.jpg")).unwrap(), "stranger");
        assert_eq!(names(tmp.path()), ["1.jpg", "2.jpg", "3.jpg", "9.jpg"]);
    }

    #[test]
    fn case_only_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let p = put(tmp.path(), "Photo.JPG", "x");
        let moved = RefCell::new(Vec::new());
        let on_moved = |a: &Path, b: &Path| moved.borrow_mut().push((a.to_path_buf(), b.to_path_buf()));
        let r = rename_one(&p, "photo.jpg", &on_moved).unwrap();
        let to = tmp.path().join("photo.jpg");
        assert_eq!(r, FileResult::Done { from: s(&p), to: s(&to) });
        assert_eq!(names(tmp.path()), ["photo.jpg"]);
        assert_eq!(*moved.borrow(), [(p, to)]);
    }

    #[test]
    fn case_only_rename_in_a_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let p = put(tmp.path(), "Photo.JPG", "x");
        apply(&[p], "{name}", 1, &no_moves).unwrap();
        assert_eq!(names(tmp.path()), ["Photo.jpg"]);
    }

    #[test]
    fn rename_one_conflicts_and_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        let b = put(tmp.path(), "b.jpg", "b");
        let moved = RefCell::new(0);
        let on_moved = |_: &Path, _: &Path| *moved.borrow_mut() += 1;
        let r = rename_one(&a, "B.jpg", &on_moved).unwrap();
        assert_eq!(r, FileResult::Conflict { from: s(&a), existing: s(&tmp.path().join("B.jpg")) });
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        assert_eq!(rename_one(&a, "a.jpg", &on_moved).unwrap(), FileResult::skipped(s(&a)));
        assert!(matches!(rename_one(&a, "con.jpg", &on_moved), Err(MediaError::Unsupported(_))));
        assert!(matches!(rename_one(&tmp.path().join("gone.jpg"), "z.jpg", &on_moved), Err(MediaError::NotFound(_))));
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&a).unwrap();
        assert!(matches!(rename_one(&a, "z.jpg", &on_moved), Err(MediaError::InUse(_))));
        drop(lock);
        assert_eq!(*moved.borrow(), 0);
        assert_eq!(names(tmp.path()), ["a.jpg", "b.jpg"]);
    }

    #[test]
    fn rename_moves_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        let b = put(tmp.path(), "b.jpg", "b");
        let moved = RefCell::new(Vec::new());
        let on_moved = |x: &Path, y: &Path| moved.borrow_mut().push((x.to_path_buf(), y.to_path_buf()));
        apply(&[a.clone(), b.clone()], "pic{nr:2}", 1, &on_moved).unwrap();
        assert_eq!(*moved.borrow(), [(a, tmp.path().join("pic01.jpg")), (b, tmp.path().join("pic02.jpg"))]);
    }

    #[test]
    fn temp_names_skip_taken_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        put(tmp.path(), ".a.0.jpg.lumen-ren", "leftover");
        let t = move_to_temp(&a).unwrap();
        assert_ne!(t.file_name().unwrap(), ".a.0.jpg.lumen-ren");
        assert!(t.file_name().unwrap().to_string_lossy().contains(".jpg."), "the extension stays in the temp name");
        assert!(t.file_name().unwrap().to_string_lossy().ends_with(".lumen-ren"));
        assert_eq!(fs::read_to_string(tmp.path().join(".a.0.jpg.lumen-ren")).unwrap(), "leftover");
        assert!(!a.exists() && t.exists());
    }

    #[test]
    fn long_paths_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dir = tmp.path().to_path_buf();
        for _ in 0..4 {
            dir = dir.join("d".repeat(80));
        }
        let verbatim = crate::edit::output::verbatim(&dir).unwrap();
        fs::create_dir_all(&verbatim).unwrap();
        let (a, b) = (dir.join("a.jpg"), dir.join("b.jpg"));
        fs::write(crate::edit::output::verbatim(&a).unwrap(), "a").unwrap();
        fs::write(crate::edit::output::verbatim(&b).unwrap(), "b").unwrap();
        assert!(dir.as_os_str().len() > 260);
        apply(&[a, b], "z{nr}", 1, &no_moves).unwrap();
        assert_eq!(names(&verbatim), ["z1.jpg", "z2.jpg"]);
        let r = rename_one(&dir.join("z1.jpg"), "Z1.jpg", &no_moves).unwrap();
        assert!(matches!(r, FileResult::Done { .. }), "{r:?}");
        assert_eq!(names(&verbatim), ["Z1.jpg", "z2.jpg"]);
    }

    #[test]
    fn braces_are_escaped_by_doubling() {
        let info = RenameInfo {
            stem: "Vacation {1}".into(),
            ext: "JPG".into(),
            date: Stamp::default(),
            camera: None,
            size: None,
            folder: "f".into(),
        };
        assert_eq!(expand("{{x}} {name}", &info, 1).unwrap(), "{x} Vacation {1}.jpg");
        // The single-file dialog starts from the escaped stem: it gives the name back unchanged.
        assert_eq!(escape("scan {final}"), "scan {{final}}");
        let own = RenameInfo { stem: "scan {final}".into(), ..info.clone() };
        assert_eq!(expand(&escape(&own.stem), &own, 1).unwrap(), "scan {final}.jpg");
        assert!(expand("a } b", &info, 1).is_err());
        assert!(expand("{{name}", &info, 1).is_err(), "a lone closing brace after an escape");
        assert_eq!(needs("{name} {{date}}").unwrap(), Needs::default());
        assert_eq!(needs("{camera}{size}").unwrap(), Needs { exif: true, size: true });
        assert!(needs("{bad}").is_err());
    }

    #[test]
    fn only_the_fields_the_template_uses_are_read_and_they_are_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("IMG_7.jpg");
        write_jpeg_with_exif(&p, 8, 6, "Test Cam", "2020:01:02 03:04:05");
        let plain = rename_info_for(&p, Needs::default());
        assert_eq!((plain.camera, plain.size, plain.date.y), (None, None, 1970));
        let full = rename_info_for(&p, Needs { exif: true, size: true });
        assert_eq!((full.camera.as_deref(), full.size, full.date.y), (Some("Test Cam"), Some((8, 6)), 2020));
        // A changed file (new size) is read again, not served from the cache.
        write_jpeg_with_exif(&p, 160, 6, "Other Cam", "2021:01:02 03:04:05");
        let again = rename_info_for(&p, Needs { exif: true, size: true });
        assert_eq!((again.camera.as_deref(), again.size), (Some("Other Cam"), Some((160, 6))));
    }

    #[test]
    fn a_newer_preview_stops_an_older_one() {
        let tmp = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (0..300).map(|i| put(tmp.path(), &format!("{i}.jpg"), "x")).collect();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let current = || calls.fetch_add(1, Ordering::SeqCst) < 10;
        let r = preview_with(&files, "n{nr}", 1, &current);
        assert!(matches!(&r, Err(MediaError::Io(m)) if m == SUPERSEDED), "{r:?}");
        let p = preview_latest(&files, "n{nr:3}", 1).unwrap();
        assert_eq!(p.len(), 300);
        assert_eq!(p[299].to, s(&tmp.path().join("n300.jpg")));
        assert!(p.iter().all(|x| x.error.is_none()));
    }

    #[test]
    fn the_plan_is_on_disk_while_files_move_and_gone_after() {
        let tmp = tempfile::tempdir().unwrap();
        let plan_file = tmp.path().join("pending-rename.json");
        let (a, b) = (put(&tmp.path().join("d"), "a.jpg", "a"), put(&tmp.path().join("d"), "b.jpg", "b"));
        let plan = vec![(a.clone(), b.clone()), (b.clone(), a.clone())];
        let seen = RefCell::new(None);
        let check = || *seen.borrow_mut() = Some(fs::read_to_string(&plan_file).unwrap());
        run_plan(&plan, Some(&plan_file), &check).unwrap();
        let written: Vec<PlanEntry> = serde_json::from_str(seen.borrow().as_ref().unwrap()).unwrap();
        assert_eq!(written.len(), 2);
        assert_eq!((written[0].orig.clone(), written[0].to.clone()), (a.clone(), b.clone()));
        assert!(written[0].temp.to_string_lossy().ends_with(".jpg.lumen-ren"));
        assert!(!plan_file.exists());
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&b).unwrap()), ("b".into(), "a".into()));
    }

    #[test]
    fn an_interrupted_batch_is_finished_at_the_next_start() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("d");
        let plan_file = tmp.path().join("pending-rename.json");
        // A swap cut off in phase 2: 1.jpg already at its final name, 2.jpg still at its temp name.
        let (one, two) = (d.join("1.jpg"), d.join("2.jpg"));
        let (t1, t2) = (d.join(".1.0.jpg.lumen-ren"), d.join(".2.0.jpg.lumen-ren"));
        put(&d, "2.jpg", "was one");
        put(&d, ".2.0.jpg.lumen-ren", "was two");
        // A chain cut off in phase 1: 3.jpg is at its temp name, its final name 9.jpg is taken.
        put(&d, ".3.0.jpg.lumen-ren", "three");
        put(&d, "9.jpg", "stranger");
        let plan = vec![
            PlanEntry { orig: one.clone(), temp: t1, to: two.clone() },
            PlanEntry { orig: two.clone(), temp: t2, to: one.clone() },
            PlanEntry { orig: d.join("3.jpg"), temp: d.join(".3.0.jpg.lumen-ren"), to: d.join("9.jpg") },
        ];
        write_plan(&plan_file, &plan).unwrap();
        assert!(recover_pending(&plan_file).is_empty());
        assert_eq!(fs::read_to_string(&one).unwrap(), "was two");
        assert_eq!(fs::read_to_string(&two).unwrap(), "was one");
        assert_eq!(fs::read_to_string(d.join("3.jpg")).unwrap(), "three", "back to its own name");
        assert_eq!(fs::read_to_string(d.join("9.jpg")).unwrap(), "stranger");
        assert_eq!(names(&d), ["1.jpg", "2.jpg", "3.jpg", "9.jpg"]);
        assert!(!plan_file.exists());
        // Nothing to do without a plan; a damaged plan is dropped.
        assert!(recover_pending(&plan_file).is_empty());
        fs::write(&plan_file, "{not json").unwrap();
        assert!(recover_pending(&plan_file).is_empty());
        assert!(!plan_file.exists());
    }

    #[test]
    fn folders_rename_too() {
        let tmp = tempfile::tempdir().unwrap();
        let album = tmp.path().join("Ferie");
        put(&album, "a.jpg", "a");
        put(tmp.path(), "Taken", "x");
        let moved = RefCell::new(Vec::new());
        let on_moved = |a: &Path, b: &Path| moved.borrow_mut().push((a.to_path_buf(), b.to_path_buf()));
        let r = rename_one(&album, "Ferie 2024", &on_moved).unwrap();
        let to = tmp.path().join("Ferie 2024");
        assert_eq!(r, FileResult::Done { from: s(&album), to: s(&to) });
        assert_eq!(fs::read_to_string(to.join("a.jpg")).unwrap(), "a");
        assert!(matches!(rename_one(&to, "taken", &on_moved).unwrap(), FileResult::Conflict { .. }));
        // Case only.
        rename_one(&to, "FERIE 2024", &on_moved).unwrap();
        assert!(names(tmp.path()).contains(&"FERIE 2024".to_string()));
        assert_eq!(moved.borrow().len(), 2);
    }
}
