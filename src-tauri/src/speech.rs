//! Subtitles made from the speech in a film, on this computer: ffmpeg takes out a stretch of sound,
//! whisper.cpp (its own process, so its memory and the graphics card are free again afterwards)
//! turns it into lines. The work starts where the film is being watched and fills in the rest from
//! there. Lines live in memory only; [`save_srt`] writes them when the user asks.
//! The engine and its model are an add-on, fetched when the user asks (addons.rs).
//! No Tauri dependency (see speech_commands.rs).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;

use crate::error::MediaError;
use crate::ffmpeg;
use crate::transcode::TranscodeError;

/// The first stretches are short, so the first lines come quickly; each is this many times longer
/// than the one before, up to the longest.
const FIRST_S: f64 = 30.0;
const LONGER: f64 = 3.0;
const STRETCH_S: f64 = 270.0;
/// A line this close to the end of a stretch may be cut off: the next stretch starts with it.
const CUT_S: f64 = 1.0;
/// Gaps shorter than this are not worth a run of their own.
const MIN_GAP_S: f64 = 0.5;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY: u32 = 0x0000_4000;
const POLL: Duration = Duration::from_millis(100);
/// How sure the model must be before the language it heard is kept for the rest of the film.
const SURE: f32 = 0.6;

pub const ENGINE: &str = "whisper-cli.exe";

pub const MODEL: &str = "ggml-large-v3-turbo-q5_0.bin";
/// Finds where somebody speaks; without it the model invents lines in quiet scenes.
pub const VOICE_FINDER: &str = "ggml-silero-v6.2.0.bin";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One subtitle; times in seconds from the start of the film.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

// ---------------------------------------------------------------------------------------------
// Which stretch comes next
// ---------------------------------------------------------------------------------------------

/// The next stretch to listen to: the first gap at or after `want`, else the first one in the film.
/// `done` is sorted and does not overlap.
pub(crate) fn next_stretch(done: &[(f64, f64)], duration: f64, want: f64, longest: f64) -> Option<(f64, f64)> {
    let mut gaps = Vec::new();
    let mut at = 0.0;
    for &(a, b) in done {
        if a - at >= MIN_GAP_S {
            gaps.push((at, a));
        }
        at = f64::max(at, b);
    }
    if duration - at >= MIN_GAP_S {
        gaps.push((at, duration));
    }
    let ahead = gaps.iter().find(|g| g.1 - want >= MIN_GAP_S).map(|g| (g.0.max(want), g.1));
    let (a, b) = ahead.or_else(|| gaps.first().copied())?;
    Some((a, b.min(a + longest)))
}

/// Adds a stretch to `done`, joining neighbours.
pub(crate) fn add_done(done: &mut Vec<(f64, f64)>, stretch: (f64, f64)) {
    done.push(stretch);
    done.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(done.len());
    for &(a, b) in done.iter() {
        match out.last_mut() {
            Some(last) if a <= last.1 + 0.001 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    *done = out;
}

/// The lines to keep of a stretch, and where it really ended: a line running into the end is left
/// for the next stretch, unless it is all there is or the film ends here.
pub(crate) fn settle(mut lines: Vec<Line>, stretch: (f64, f64), film_end: bool) -> (Vec<Line>, f64) {
    if !film_end {
        if let Some(last) = lines.last() {
            if stretch.1 - last.end < CUT_S && last.start - stretch.0 >= MIN_GAP_S {
                let end = last.start;
                lines.pop();
                return (lines, end);
            }
        }
    }
    (lines, stretch.1)
}

// ---------------------------------------------------------------------------------------------
// whisper.cpp's output
// ---------------------------------------------------------------------------------------------

fn clock(t: &str) -> Option<f64> {
    let mut parts = t.trim().split(':');
    let (h, m, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    Some(h.parse::<u32>().ok()? as f64 * 3600.0 + m.parse::<u32>().ok()? as f64 * 60.0 + s.replace(',', ".").parse::<f64>().ok()?)
}

/// Sounds the model describes instead of words: "[Music]", "(laughs)", "♪".
fn only_a_sound(text: &str) -> bool {
    let t = text.trim();
    let wrapped = |a: char, b: char| t.starts_with(a) && t.ends_with(b);
    wrapped('[', ']') || wrapped('(', ')') || wrapped('*', '*') || !t.chars().any(char::is_alphanumeric)
}

/// `[00:00:01.000 --> 00:00:04.500]   Hello there.` with times from the start of the stretch.
pub(crate) fn parse_segment(line: &str, offset: f64) -> Option<Line> {
    let (times, text) = line.trim_start().strip_prefix('[')?.split_once(']')?;
    let (a, b) = times.split_once("-->")?;
    let (start, end) = (clock(a)?, clock(b)?);
    let text = text.trim();
    if end <= start || only_a_sound(text) {
        return None;
    }
    Some(Line { start: start + offset, end: end + offset, text: text.to_string() })
}

/// Two rows of subtitles.
const LONGEST_CHARS: usize = 84;
/// A line stays at least this long, when the next one allows it.
const SHORTEST_S: f64 = 1.2;

/// One stretch of speech as subtitles: split between sentences when it is too long for one, else
/// after a comma, else between words. The engine times a stretch well but its words badly, so each
/// part gets time by its length.
pub(crate) fn split(segment: &Line) -> Vec<Line> {
    let words: Vec<&str> = segment.text.split_whitespace().collect();
    let count = |w: &[&str]| w.iter().map(|w| w.chars().count() + 1).sum::<usize>().saturating_sub(1);
    let capital = |w: &str| w.chars().find(|c| c.is_alphanumeric()).is_some_and(char::is_uppercase);
    let mut parts: Vec<&[&str]> = Vec::new();
    let mut rest = &words[..];
    while count(rest) > LONGEST_CHARS {
        let most = (1..rest.len()).take_while(|&n| count(&rest[..n]) <= LONGEST_CHARS).last().unwrap_or(1);
        // "kl. 8" goes on: a new sentence starts with a capital.
        let sentence = (1..=most).rev().find(|&n| rest[n - 1].ends_with(['.', '?', '!', '…']) && capital(rest[n]));
        let comma = (1..=most).rev().find(|&n| rest[n - 1].ends_with(',') && count(&rest[..n]) * 3 >= LONGEST_CHARS);
        let (part, next) = rest.split_at(sentence.or(comma).unwrap_or(most));
        parts.push(part);
        rest = next;
    }
    parts.push(rest);
    let all: usize = parts.iter().map(|p| count(p)).sum::<usize>().max(1);
    let (mut out, mut at) = (Vec::new(), 0);
    for p in parts.into_iter().filter(|p| !p.is_empty()) {
        let time = |n: usize| segment.start + (segment.end - segment.start) * n as f64 / all as f64;
        out.push(Line { start: time(at), end: time(at + count(p)), text: p.join(" ") });
        at += count(p);
    }
    out
}

/// Short lines stay long enough to be read.
pub(crate) fn linger(lines: &mut [Line]) {
    for i in 0..lines.len() {
        let next = lines.get(i + 1).map_or(f64::INFINITY, |l| l.start);
        let l = &mut lines[i];
        l.end = l.end.max((l.start + SHORTEST_S).min(next));
    }
}

/// `... auto-detected language: da (p = 0.981234)`
pub(crate) fn parse_language(line: &str) -> Option<(String, f32)> {
    let rest = line.split_once("auto-detected language:")?.1.trim();
    let (lang, p) = rest.split_once('(')?;
    let p = p.split_once('=')?.1.trim().trim_end_matches(')').trim();
    Some((lang.trim().to_string(), p.parse().ok()?))
}

// ---------------------------------------------------------------------------------------------
// Listening
// ---------------------------------------------------------------------------------------------

pub struct Heard {
    pub lines: Vec<Line>,
    /// The language and how sure the model was, when it was asked to find out.
    pub language: Option<(String, f32)>,
}

/// Turns one stretch of a film into lines; whisper.cpp in the app, a fake in tests.
pub trait Listener: Send + Sync {
    fn hear(&self, film: &Path, stream: Option<u32>, stretch: (f64, f64), language: Option<&str>, cancel: &AtomicBool) -> Result<Heard, TranscodeError>;
}

pub struct Whisper {
    /// The add-on's folder.
    pub dir: PathBuf,
    /// Holds the sound being listened to while it is.
    pub temp: PathBuf,
}

fn failed(m: impl Into<String>) -> TranscodeError {
    TranscodeError::Failed(MediaError::Io(m.into()))
}

/// 16 kHz mono, what the model listens to. A track starting late is filled with silence.
pub(crate) fn sound_args(film: &Path, stream: Option<u32>, (a, b): (f64, f64), target: &Path) -> Vec<OsString> {
    let map = stream.map_or_else(|| "0:a:0".to_string(), |s| format!("0:{s}"));
    let mut args: Vec<OsString> = vec!["-ss".into(), format!("{a:.3}").into(), "-t".into(), format!("{:.3}", b - a).into(), "-i".into(), film.into()];
    for s in ["-map", &map, "-vn", "-sn", "-dn", "-af", "aresample=16000:async=1:first_pts=0", "-ac", "1", "-c:a", "pcm_s16le", "-f", "wav"] {
        args.push(s.into());
    }
    args.push(target.into());
    args
}

impl Whisper {
    fn args(&self, sound: &Path, language: Option<&str>) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["-m".into(), self.dir.join(MODEL).into(), "-f".into(), sound.into(), "-l".into(), language.unwrap_or("auto").into()];
        args.extend(["--vad".into(), "-vm".into(), self.dir.join(VOICE_FINDER).into()]);
        // Room around the speech, or the last word of a sentence is cut; nothing carried
        // over from earlier lines (that is how the model gets stuck repeating one).
        args.extend(["-vp", "200", "-mc", "0", "-sns"].map(OsString::from));
        args
    }

    fn run(&self, sound: &Path, offset: f64, language: Option<&str>, cancel: &AtomicBool) -> Result<Heard, TranscodeError> {
        let mut child = ffmpeg::command(&self.dir.join(ENGINE))
            // The film being watched comes first.
            .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY)
            .args(self.args(sound, language))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| failed(format!("could not start the speech engine: {e}")))?;
        ffmpeg::ends_with_lumen(&child);
        let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
            end(&mut child);
            return Err(failed("the speech engine's output could not be read"));
        };
        let lines = std::thread::spawn(move || {
            let mut out = Vec::new();
            for line in BufReader::new(stdout).split(b'\n') {
                match line {
                    Ok(l) => out.extend(parse_segment(&String::from_utf8_lossy(&l), offset)),
                    Err(e) => {
                        eprintln!("lumen: reading the speech engine's lines failed: {e}");
                        break;
                    }
                }
            }
            out
        });
        let notes = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Err(e) = stderr.read_to_end(&mut bytes) {
                eprintln!("lumen: reading the speech engine's messages failed: {e}");
            }
            String::from_utf8_lossy(&bytes).into_owned()
        });
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                end(&mut child);
                return Err(TranscodeError::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => std::thread::sleep(POLL),
                Err(e) => return Err(failed(format!("the speech engine: {e}"))),
            }
        };
        let lines = lines.join().map_err(|_| failed("the speech engine's lines could not be read"))?;
        let notes = notes.join().map_err(|_| failed("the speech engine's messages could not be read"))?;
        if !status.success() {
            return Err(failed(format!("the speech engine stopped: {}", ffmpeg::last_line(&notes))));
        }
        Ok(Heard { lines, language: notes.lines().find_map(parse_language) })
    }
}

fn end(child: &mut Child) {
    if let Err(e) = child.kill() {
        eprintln!("lumen: could not stop a helper process: {e}");
    }
    if let Err(e) = child.wait() {
        eprintln!("lumen: could not wait for a helper process to stop: {e}");
    }
}

impl Listener for Whisper {
    fn hear(&self, film: &Path, stream: Option<u32>, stretch: (f64, f64), language: Option<&str>, cancel: &AtomicBool) -> Result<Heard, TranscodeError> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        fs::create_dir_all(&self.temp).map_err(|e| TranscodeError::Failed(e.into()))?;
        let sound = self.temp.join(format!("{}-{n}.part.wav", std::process::id()));
        let result = ffmpeg::run_ffmpeg(&sound_args(film, stream, stretch, &sound), None, cancel, &|_| {}).and_then(|()| self.run(&sound, stretch.0, language, cancel));
        remove(&sound);
        result
    }
}

fn remove(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("lumen: could not remove {}: {e}", path.display()),
    }
}

// ---------------------------------------------------------------------------------------------
// The films listened to since Lumen started
// ---------------------------------------------------------------------------------------------

/// The same version of the same file and sound track.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FilmKey {
    path: String,
    size: u64,
    modified: i64,
    stream: Option<u32>,
}

impl FilmKey {
    pub fn of(film: &Path, stream: Option<u32>) -> Result<FilmKey, MediaError> {
        let md = fs::metadata(film)?;
        Ok(FilmKey { path: film.to_string_lossy().replace('/', "\\").to_lowercase(), size: md.len(), modified: crate::scan::modified_ms(&md), stream })
    }
}

#[derive(Debug, Clone, Default)]
struct Script {
    lines: Vec<Line>,
    done: Vec<(f64, f64)>,
    language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lines {
    pub lines: Vec<Line>,
    pub language: Option<String>,
    /// 0–100 of the film listened to.
    pub percent: u8,
    /// The parts listened to, in seconds.
    pub done: Vec<(f64, f64)>,
}

struct Job {
    key: FilmKey,
    cancel: AtomicBool,
    /// Leaves the stretch being listened to: the job is cancelled, or another part is wanted first.
    leave: AtomicBool,
    /// Where the film is being watched: the work goes on from there.
    want: Mutex<f64>,
    now: Mutex<(f64, f64)>,
}

impl Job {
    fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.leave.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Speech {
    scripts: Mutex<HashMap<FilmKey, Script>>,
    /// One film at a time.
    job: Mutex<Option<Arc<Job>>>,
}

fn percent(done: &[(f64, f64)], duration: f64) -> u8 {
    if duration <= 0.0 {
        return 100;
    }
    let sum: f64 = done.iter().map(|d| d.1 - d.0).sum();
    (sum / duration * 100.0).clamp(0.0, 100.0) as u8
}

impl Speech {
    pub fn lines(&self, key: &FilmKey, duration: f64) -> Lines {
        let scripts = lock(&self.scripts);
        match scripts.get(key) {
            Some(s) => Lines { lines: s.lines.clone(), language: s.language.clone(), percent: percent(&s.done, duration), done: s.done.clone() },
            None => Lines { lines: Vec::new(), language: None, percent: 0, done: Vec::new() },
        }
    }

    /// The film is being watched from `at` now. When that part is neither heard nor being listened
    /// to, it comes at once.
    pub fn want(&self, key: &FilmKey, at: f64) {
        let Some(job) = lock(&self.job).clone().filter(|j| j.key == *key) else { return };
        *lock(&job.want) = at;
        let within = |&(a, b): &(f64, f64)| at >= a && at < b;
        let heard = lock(&self.scripts).get(key).is_some_and(|s| s.done.iter().any(within));
        if !heard && !within(&lock(&job.now)) {
            job.leave.store(true, Ordering::Relaxed);
        }
    }

    /// Stops the work on this film; what was heard is kept. Another film's work goes on (a page
    /// that is left late must not stop the next one).
    pub fn stop(&self, key: &FilmKey) {
        let mut job = lock(&self.job);
        if job.as_ref().is_some_and(|j| j.key == *key) {
            if let Some(job) = job.take() {
                job.stop();
            }
        }
    }

    /// Listens to what is left of the film, from `at` onwards and then what comes before, calling
    /// `heard` after each stretch. Another film's work is stopped. Returns when it is all done.
    pub fn listen(&self, listener: &dyn Listener, film: &Path, key: FilmKey, duration: f64, at: f64, heard: &dyn Fn(Lines)) -> Result<(), TranscodeError> {
        let job = Arc::new(Job { key: key.clone(), cancel: AtomicBool::new(false), leave: AtomicBool::new(false), want: Mutex::new(at), now: Mutex::new((0.0, 0.0)) });
        if let Some(old) = lock(&self.job).replace(job.clone()) {
            old.stop();
        }
        let result = self.work(listener, film, &job, duration, heard);
        let mut current = lock(&self.job);
        if current.as_ref().is_some_and(|j| Arc::ptr_eq(j, &job)) {
            *current = None;
        }
        result
    }

    fn work(&self, listener: &dyn Listener, film: &Path, job: &Job, duration: f64, heard: &dyn Fn(Lines)) -> Result<(), TranscodeError> {
        let mut longest = FIRST_S;
        loop {
            if job.cancel.load(Ordering::Relaxed) {
                return Err(TranscodeError::Cancelled);
            }
            let (done, language) = {
                let mut scripts = lock(&self.scripts);
                let s = scripts.entry(job.key.clone()).or_default();
                (s.done.clone(), s.language.clone())
            };
            let want = *lock(&job.want);
            let Some(stretch) = next_stretch(&done, duration, want, longest) else { return Ok(()) };
            *lock(&job.now) = stretch;
            job.leave.store(job.cancel.load(Ordering::Relaxed), Ordering::Relaxed);
            let got = match listener.hear(film, job.key.stream, stretch, language.as_deref(), &job.leave) {
                Err(TranscodeError::Cancelled) if !job.cancel.load(Ordering::Relaxed) => {
                    longest = FIRST_S;
                    continue;
                }
                got => got?,
            };
            longest = (longest * LONGER).min(STRETCH_S);
            let (whole, end) = settle(got.lines, stretch, duration - stretch.1 < MIN_GAP_S);
            let mut lines: Vec<Line> = whole.iter().flat_map(split).collect();
            linger(&mut lines);
            {
                let mut scripts = lock(&self.scripts);
                let s = scripts.entry(job.key.clone()).or_default();
                if s.language.is_none() && !lines.is_empty() {
                    s.language = got.language.filter(|l| l.1 >= SURE).map(|l| l.0);
                }
                s.lines.extend(lines);
                s.lines.sort_by(|a, b| a.start.total_cmp(&b.start));
                add_done(&mut s.done, (stretch.0, end));
            }
            heard(self.lines(&job.key, duration));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------------------------

fn srt_time(s: f64) -> String {
    let ms = (s.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn to_srt(lines: &[Line]) -> String {
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        out.push_str(&format!("{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, srt_time(l.start), srt_time(l.end), l.text));
    }
    out
}

/// Writes `<film>.<language>.srt` next to the film; an existing file is never replaced
/// (`<film>.<language> (2).srt`).
pub fn save_srt(film: &Path, script: &Lines) -> Result<PathBuf, MediaError> {
    let stem = film.file_stem().ok_or_else(|| MediaError::NotFound(film.display().to_string()))?.to_string_lossy().into_owned();
    let lang = script.language.as_ref().map(|l| format!(".{l}")).unwrap_or_default();
    for n in 1..1000 {
        let count = if n == 1 { String::new() } else { format!(" ({n})") };
        let target = film.with_file_name(format!("{stem}{lang}{count}.srt"));
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(to_srt(&script.lines).as_bytes()) {
                    drop(f);
                    remove(&target);
                    return Err(e.into());
                }
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(MediaError::Io(format!("too many subtitle files for {stem}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: f64, end: f64, text: &str) -> Line {
        Line { start, end, text: text.into() }
    }

    #[test]
    fn reads_the_engines_lines() {
        assert_eq!(parse_segment("[00:00:01.000 --> 00:01:02.500]   Hej med dig\r", 60.0), Some(line(61.0, 122.5, "Hej med dig")));
        assert_eq!(parse_segment("[00:00:00.000 --> 00:00:01.000]  [loud music]", 0.0), None);
        assert_eq!(parse_segment("[00:00:00.000 --> 00:00:01.000]  ♪", 0.0), None);
        assert_eq!(parse_segment("whisper_init: loading", 0.0), None);
    }

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn long_speech_splits_between_sentences() {
        let short = line(0.0, 2.0, "Tror du det? Nej.");
        assert_eq!(split(&short), vec![short.clone()]);
        let got = split(&line(10.0, 20.0, "Vi mødes ved havnen kl. 8 i morgen tidlig. Husk at tage din jakke med, for det bliver koldt."));
        assert_eq!(texts(&got), ["Vi mødes ved havnen kl. 8 i morgen tidlig.", "Husk at tage din jakke med, for det bliver koldt."]);
        assert_eq!((got[0].start, got[0].end, got[1].end), (10.0, got[1].start, 20.0));
        assert!((14.0..15.0).contains(&got[0].end));
    }

    #[test]
    fn a_long_sentence_splits_after_a_comma_else_between_words() {
        let got = split(&line(0.0, 9.0, "jeg har talt med politiet om det i går, og de siger at bilen blev fundet i skoven i nat af en mand"));
        assert_eq!(texts(&got), ["jeg har talt med politiet om det i går,", "og de siger at bilen blev fundet i skoven i nat af en mand"]);
        let got = split(&line(0.0, 9.0, &["ordet"; 40].join(" ")));
        assert!(got.iter().all(|l| l.text.chars().count() <= LONGEST_CHARS));
        assert_eq!(got.iter().map(|l| l.text.split(' ').count()).sum::<usize>(), 40);
        assert_eq!(split(&line(0.0, 9.0, &"x".repeat(200))).len(), 1);
    }

    #[test]
    fn short_lines_stay_until_the_next() {
        let mut l = vec![line(0.0, 0.3, "a"), line(1.0, 1.2, "b")];
        linger(&mut l);
        assert_eq!((l[0].end, l[1].end), (1.0, 2.2));
    }

    #[test]
    fn reads_the_language() {
        assert_eq!(parse_language("whisper_full_with_state: auto-detected language: da (p = 0.981234)"), Some(("da".into(), 0.981234)));
        assert_eq!(parse_language("something else"), None);
    }

    #[test]
    fn goes_on_from_where_the_film_is_watched_and_then_from_the_start() {
        assert_eq!(next_stretch(&[], 1000.0, 400.0, 60.0), Some((400.0, 460.0)));
        assert_eq!(next_stretch(&[(400.0, 460.0)], 1000.0, 410.0, 300.0), Some((460.0, 760.0)));
        assert_eq!(next_stretch(&[(400.0, 1000.0)], 1000.0, 410.0, 300.0), Some((0.0, 300.0)));
        assert_eq!(next_stretch(&[(0.0, 300.0), (400.0, 1000.0)], 1000.0, 990.0, 300.0), Some((300.0, 400.0)));
        assert_eq!(next_stretch(&[(0.0, 999.8)], 1000.0, 0.0, 300.0), None);
    }

    #[test]
    fn joins_stretches() {
        let mut done = vec![(0.0, 10.0), (20.0, 30.0)];
        add_done(&mut done, (10.0, 20.0));
        assert_eq!(done, vec![(0.0, 30.0)]);
        add_done(&mut done, (40.0, 50.0));
        assert_eq!(done, vec![(0.0, 30.0), (40.0, 50.0)]);
    }

    #[test]
    fn a_line_cut_by_the_end_is_heard_again() {
        let lines = vec![line(1.0, 3.0, "a"), line(57.0, 60.0, "cut")];
        assert_eq!(settle(lines.clone(), (0.0, 60.0), false), (vec![line(1.0, 3.0, "a")], 57.0));
        assert_eq!(settle(lines.clone(), (0.0, 60.0), true), (lines, 60.0));
        // One line filling the whole stretch is kept, or it would be heard for ever.
        let all = vec![line(0.0, 60.0, "a")];
        assert_eq!(settle(all.clone(), (0.0, 60.0), false), (all, 60.0));
    }

    #[test]
    fn sound_of_one_stretch() {
        let args: Vec<String> = sound_args(Path::new("C:\\f.mkv"), Some(2), (60.0, 90.5), Path::new("C:\\s.wav")).iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args.join(" "), "-ss 60.000 -t 30.500 -i C:\\f.mkv -map 0:2 -vn -sn -dn -af aresample=16000:async=1:first_pts=0 -ac 1 -c:a pcm_s16le -f wav C:\\s.wav");
    }

    /// Says one line a second into each stretch.
    struct Fake {
        asked: Mutex<Vec<((f64, f64), Option<String>)>>,
    }
    impl Listener for Fake {
        fn hear(&self, _: &Path, _: Option<u32>, s: (f64, f64), language: Option<&str>, _: &AtomicBool) -> Result<Heard, TranscodeError> {
            lock(&self.asked).push((s, language.map(str::to_string)));
            Ok(Heard { lines: vec![line(s.0 + 1.0, s.0 + 2.0, "x")], language: Some(("da".into(), 0.9)) })
        }
    }

    #[test]
    fn listens_to_the_whole_film_once() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("Film.mkv");
        fs::write(&film, b"x").unwrap();
        let key = FilmKey::of(&film, None).unwrap();
        let (speech, fake) = (Speech::default(), Fake { asked: Mutex::new(Vec::new()) });
        let steps = Mutex::new(Vec::new());
        speech.listen(&fake, &film, key.clone(), 500.0, 200.0, &|l| lock(&steps).push(l.percent)).unwrap();
        let asked = lock(&fake.asked).clone();
        assert_eq!(asked, vec![((200.0, 230.0), None), ((230.0, 320.0), Some("da".into())), ((320.0, 500.0), Some("da".into())), ((0.0, 200.0), Some("da".into()))]);
        assert_eq!(*lock(&steps), vec![6, 24, 60, 100]);
        let all = speech.lines(&key, 500.0);
        assert_eq!(all.lines.iter().map(|l| l.start).collect::<Vec<_>>(), vec![1.0, 201.0, 231.0, 321.0]);
        speech.listen(&fake, &film, key, 500.0, 0.0, &|_| panic!("nothing is left")).unwrap();
        assert!(lock(&speech.job).is_none());
    }

    struct Stopping<'a>(&'a Speech, FilmKey);
    impl Listener for Stopping<'_> {
        fn hear(&self, _: &Path, _: Option<u32>, _: (f64, f64), _: Option<&str>, cancel: &AtomicBool) -> Result<Heard, TranscodeError> {
            self.0.stop(&self.1);
            assert!(cancel.load(Ordering::Relaxed));
            Err(TranscodeError::Cancelled)
        }
    }

    /// Jumps to 400 s while the second stretch is being listened to.
    struct Jumping<'a>(&'a Speech, FilmKey, Mutex<Vec<(f64, f64)>>);
    impl Listener for Jumping<'_> {
        fn hear(&self, _: &Path, _: Option<u32>, s: (f64, f64), _: Option<&str>, leave: &AtomicBool) -> Result<Heard, TranscodeError> {
            lock(&self.2).push(s);
            if s == (30.0, 120.0) {
                self.0.want(&self.1, 60.0);
                assert!(!leave.load(Ordering::Relaxed), "within this stretch");
                self.0.want(&self.1, 400.0);
                assert!(leave.load(Ordering::Relaxed));
                return Err(TranscodeError::Cancelled);
            }
            Ok(Heard { lines: Vec::new(), language: None })
        }
    }

    #[test]
    fn a_jump_in_the_film_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("Film.mkv");
        fs::write(&film, b"x").unwrap();
        let (speech, key) = (Speech::default(), FilmKey::of(&film, None).unwrap());
        let jumping = Jumping(&speech, key.clone(), Mutex::new(Vec::new()));
        speech.listen(&jumping, &film, key.clone(), 500.0, 0.0, &|_| {}).unwrap();
        assert_eq!(lock(&jumping.2)[..4], [(0.0, 30.0), (30.0, 120.0), (400.0, 430.0), (430.0, 500.0)]);
        assert_eq!(speech.lines(&key, 500.0).percent, 100);
    }

    #[test]
    fn stops_when_the_film_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("Film.mkv");
        fs::write(&film, b"x").unwrap();
        let speech = Speech::default();
        let r = speech.listen(&Stopping(&speech, FilmKey::of(&film, None).unwrap()), &film, FilmKey::of(&film, None).unwrap(), 500.0, 0.0, &|_| {});
        assert!(matches!(r, Err(TranscodeError::Cancelled)));
    }

    #[test]
    fn saves_next_to_the_film_without_replacing() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("Film.2024.mkv");
        let script = Lines { lines: vec![line(3661.5, 3662.0, "Hej")], language: Some("da".into()), percent: 100, done: Vec::new() };
        let a = save_srt(&film, &script).unwrap();
        let b = save_srt(&film, &script).unwrap();
        assert_eq!(a.file_name().unwrap(), "Film.2024.da.srt");
        assert_eq!(b.file_name().unwrap(), "Film.2024.da (2).srt");
        assert_eq!(fs::read_to_string(a).unwrap(), "1\r\n01:01:01,500 --> 01:01:02,000\r\nHej\r\n\r\n");
    }

    /// By hand, with the add-on's folder in LUMEN_SPEECH_DIR and a film in LUMEN_SPEECH_FILM:
    /// `cargo test --lib -- --ignored --nocapture hears_a_film`.
    #[test]
    #[ignore]
    fn hears_a_film() {
        let var = |n: &str| PathBuf::from(std::env::var_os(n).unwrap_or_else(|| panic!("{n} is not set")));
        let (film, temp) = (var("LUMEN_SPEECH_FILM"), tempfile::tempdir().unwrap());
        let whisper = Whisper { dir: var("LUMEN_SPEECH_DIR"), temp: temp.path().to_path_buf() };
        let duration = ffmpeg::probe(&film).unwrap().duration.unwrap();
        let (speech, key, started) = (Speech::default(), FilmKey::of(&film, None).unwrap(), std::time::Instant::now());
        speech.listen(&whisper, &film, key.clone(), duration, 0.0, &|l| println!("{} % after {:.1?}, language {:?}", l.percent, started.elapsed(), l.language)).unwrap();
        for l in speech.lines(&key, duration).lines {
            println!("{:7.2} {:7.2}  {}", l.start, l.end, l.text);
        }
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0, "the sound is not left behind");
    }
}
