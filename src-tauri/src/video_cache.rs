//! Converted copies of videos the webview cannot play, kept on disk so a video is converted once.
//! One conversion runs at a time; a newer request for the same video cancels the older one (for
//! sound it waits for it instead, so the player takes over a copy the queue started).
//! With FFmpeg the copy keeps the picture untouched when its codec plays (see
//! [`crate::ffmpeg::to_playable_mp4`]); without it Windows Media Foundation converts to H.264.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::MediaError;
use crate::scan;
use crate::thumbs::cache_key;
use crate::transcode::{to_mp4, TranscodeError};

type Convert = dyn Fn(&Path, &Path, &AtomicBool, &dyn Fn(f32)) -> Result<(), TranscodeError> + Send + Sync;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct VideoCache {
    dir: PathBuf,
    /// Cache key -> cancel flag of the newest request for that video, and how many requests share it.
    waiting: Mutex<HashMap<String, (Arc<AtomicBool>, usize)>>,
    /// A newer request for a copy being made waits for it (sound) instead of cancelling it (video).
    join: bool,
    /// Key of a version -> key of the version it became by a change that keeps its picture and
    /// sound (tags rewritten, see [`follow`](Self::follow)): its copy is stored under the newer key.
    moved: Mutex<HashMap<String, String>>,
    /// Held while converting: conversions use every core, so they queue.
    busy: Mutex<()>,
    convert: Box<Convert>,
    /// Extension of the copies ("mp4" for video, "flac" for sound).
    ext: &'static str,
    /// Added to the cache key: copies made by another engine are not mixed up ("-ff" for FFmpeg).
    variant: fn() -> &'static str,
}

/// FFmpeg when it is installed (falling back to Media Foundation if FFmpeg fails), else Media Foundation.
fn convert_video(source: &Path, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
    if crate::ffmpeg::tools().is_some() {
        match crate::ffmpeg::to_playable_mp4(source, target, cancel, progress) {
            Err(TranscodeError::Failed(e)) => {
                eprintln!("lumen: FFmpeg could not convert {} ({e}); trying Windows Media Foundation", source.display());
            }
            other => return other,
        }
    }
    to_mp4(source, target, cancel, progress)
}

fn engine_variant() -> &'static str {
    if crate::ffmpeg::tools().is_some() {
        // "-ff2": copies that keep every sound track and only copy a picture the webview decodes.
        "-ff2"
    } else {
        ""
    }
}

impl VideoCache {
    pub fn new(dir: PathBuf) -> VideoCache {
        VideoCache { variant: engine_variant, ..VideoCache::with_converter(dir, Box::new(convert_video)) }
    }

    /// Lossless FLAC copies of sound the webview can't play (WMA, AIFF, ALAC, AMR, ...): the same
    /// samples, at the source's own sample rate and bit depth.
    pub fn audio(dir: PathBuf) -> VideoCache {
        let convert: Box<Convert> = Box::new(|source, target, cancel, progress| {
            crate::audio::export(source, target, &crate::audio::AudioEdit::default(), crate::audio::AudioFormat::Flac, cancel, progress)
        });
        VideoCache { ext: "flac", join: true, ..VideoCache::with_converter(dir, convert) }
    }

    fn with_converter(dir: PathBuf, convert: Box<Convert>) -> VideoCache {
        VideoCache {
            dir,
            waiting: Mutex::new(HashMap::new()),
            join: false,
            moved: Mutex::new(HashMap::new()),
            busy: Mutex::new(()),
            convert,
            ext: "mp4",
            variant: || "",
        }
    }

    fn key(&self, source: &Path) -> Result<String, MediaError> {
        let md = fs::metadata(source)?;
        Ok(format!("{}{}", cache_key(source, md.len(), scan::modified_ms(&md)), (self.variant)()))
    }

    fn file_of(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.{}", self.ext))
    }

    /// Where the copy for `key` is stored: under the key of the version it became, if it moved.
    fn stored(&self, key: &str) -> PathBuf {
        match lock(&self.moved).get(key) {
            Some(newer) => self.file_of(newer),
            None => self.file_of(key),
        }
    }

    /// Where the converted copy of `source` (as it is on disk now) lives, whether or not it exists.
    pub fn file_for(&self, source: &Path) -> Result<PathBuf, MediaError> {
        Ok(self.file_of(&self.key(source)?))
    }

    /// The version of `source` the cache knows it by, to pass to [`follow`](Self::follow).
    pub fn version(&self, source: &Path) -> Result<String, MediaError> {
        self.key(source)
    }

    /// `source` was rewritten without changing its picture or sound (its tags) since it was
    /// version `before`: the copy of that version, made or being made, serves the file as it is
    /// now, so playback goes on and nothing is converted again.
    pub fn follow(&self, before: &str, source: &Path) {
        let now = match self.key(source) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("lumen: the copy of {} can't follow its change: {e}", source.display());
                return;
            }
        };
        if now == before {
            return;
        }
        // Held while moving, so a conversion that ends now stores its copy where it belongs.
        let mut moved = lock(&self.moved);
        for newer in moved.values_mut() {
            if newer == before {
                newer.clone_from(&now);
            }
        }
        let old = moved.get(before).map_or_else(|| self.file_of(before), |k| self.file_of(k));
        if old.is_file() {
            let new = self.file_of(&now);
            if let Err(e) = fs::rename(&old, &new) {
                eprintln!("lumen: could not move the copy {} to {}: {e}", old.display(), new.display());
            }
        } else if lock(&self.waiting).contains_key(before) {
            moved.insert(before.to_string(), now);
        }
    }

    /// Makes sure the converted copy of `source` exists. Returns once it does; `progress` gets
    /// 0.0–1.0 while converting. Fails with `Io("cancelled")` when [`cancel`](Self::cancel) or a
    /// newer request for the same video stopped it.
    pub fn prepare(&self, source: &Path, progress: &dyn Fn(f32)) -> Result<(), MediaError> {
        let key = self.key(source)?;
        let cancel = {
            let mut waiting = lock(&self.waiting);
            match waiting.get_mut(&key) {
                // Waits for the running request and shares its outcome (and its cancel).
                Some((running, n)) if self.join && !running.load(Ordering::Relaxed) => {
                    *n += 1;
                    running.clone()
                }
                _ => {
                    let cancel = Arc::new(AtomicBool::new(false));
                    if let Some((older, _)) = waiting.insert(key.clone(), (cancel.clone(), 1)) {
                        older.store(true, Ordering::Relaxed);
                    }
                    cancel
                }
            }
        };
        let result = self.convert_one(source, &key, &cancel, progress);
        let mut waiting = lock(&self.waiting);
        if let Some((c, n)) = waiting.get_mut(&key) {
            if Arc::ptr_eq(c, &cancel) {
                *n -= 1;
                if *n == 0 {
                    waiting.remove(&key);
                }
            }
        }
        result
    }

    fn convert_one(&self, source: &Path, key: &str, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), MediaError> {
        let cancelled = || MediaError::Io("cancelled".to_string());
        let _busy = lock(&self.busy);
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let file = self.stored(key);
        if file.is_file() {
            // Mark as used now, so pruning removes the least recently watched first.
            if let Err(e) = fs::File::options().write(true).open(&file).and_then(|f| f.set_modified(SystemTime::now())) {
                eprintln!("lumen: could not touch {}: {e}", file.display());
            }
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let part = self.dir.join(format!("{key}.part.{}", self.ext));
        match fs::remove_file(&part) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(MediaError::from(e)),
        }
        match (self.convert)(source, &part, cancel, progress) {
            Ok(()) => {
                let moved = lock(&self.moved);
                let file = moved.get(key).map_or_else(|| self.file_of(key), |k| self.file_of(k));
                Ok(fs::rename(&part, file)?)
            }
            Err(TranscodeError::Cancelled) => Err(cancelled()),
            Err(TranscodeError::Failed(e)) => Err(e),
        }
    }

    /// Stops a conversion of `source` that is waiting or running. Unknown videos are ignored.
    pub fn cancel(&self, source: &Path) {
        let Ok(key) = self.key(source) else { return };
        if let Some((c, _)) = lock(&self.waiting).get(&key) {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// Deletes the least recently watched copies until the total is at most `max_bytes`, and any
    /// partial file a crash left behind.
    pub fn prune(&self, max_bytes: u64) {
        prune_dir(&self.dir, &[self.ext], max_bytes);
    }
}

/// Deletes the least recently used files with one of `exts` in `dir` until their total is at most
/// `max_bytes`, and every partial (`*.part.<ext>`) file a crash left behind (at start, when nothing
/// is being converted).
pub(crate) fn prune_dir(dir: &Path, exts: &[&str], max_bytes: u64) {
    prune(dir, exts, max_bytes, &[], true);
}

/// Like [`prune_dir`] while the app runs: the files in `keep` (in use) and partial files (being
/// written) stay.
pub(crate) fn prune_dir_keeping(dir: &Path, exts: &[&str], max_bytes: u64, keep: &[PathBuf]) {
    prune(dir, exts, max_bytes, keep, false);
}

fn prune(dir: &Path, exts: &[&str], max_bytes: u64, keep: &[PathBuf], partials: bool) {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            eprintln!("lumen: could not list cache {}: {e}", dir.display());
            return;
        }
    };
    let remove = |path: &Path| match fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("lumen: could not prune {}: {e}", path.display());
            false
        }
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if exts.iter().any(|ext| name.ends_with(&format!(".part.{ext}"))) {
            if partials {
                remove(&path);
            }
        } else if exts.iter().any(|ext| name.ends_with(&format!(".{ext}"))) {
            match entry.metadata() {
                Ok(md) => files.push((md.modified().unwrap_or(UNIX_EPOCH), md.len(), path)),
                Err(e) => eprintln!("lumen: could not read {}: {e}", path.display()),
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if keep.contains(&path) {
            continue;
        }
        if remove(&path) {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn fake(calls: Arc<AtomicUsize>) -> Box<Convert> {
        Box::new(move |_, target, cancel, progress| {
            calls.fetch_add(1, Ordering::SeqCst);
            if cancel.load(Ordering::Relaxed) {
                return Err(TranscodeError::Cancelled);
            }
            progress(0.5);
            fs::write(target, b"mp4").unwrap();
            Ok(())
        })
    }

    #[test]
    fn converts_once_and_follows_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.avi");
        fs::write(&src, b"one").unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let cache = VideoCache::with_converter(dir.path().join("cache"), fake(calls.clone()));
        let seen = Mutex::new(Vec::new());
        cache.prepare(&src, &|p| seen.lock().unwrap().push(p)).unwrap();
        cache.prepare(&src, &|_| {}).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(*seen.lock().unwrap(), vec![0.5]);
        let first = cache.file_for(&src).unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"mp4");
        // A changed source gets its own copy.
        fs::write(&src, b"longer").unwrap();
        assert_ne!(cache.file_for(&src).unwrap(), first);
        cache.prepare(&src, &|_| {}).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(matches!(cache.prepare(&dir.path().join("nope.avi"), &|_| {}), Err(MediaError::NotFound(_))));
    }

    /// A converter that waits until `go` is set, so a test can act while it runs.
    fn gated(calls: Arc<AtomicUsize>, go: Arc<AtomicBool>) -> Box<Convert> {
        Box::new(move |_, target, cancel, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            while !go.load(Ordering::SeqCst) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(TranscodeError::Cancelled);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            fs::write(target, b"flac").unwrap();
            Ok(())
        })
    }

    fn wait_for(calls: &AtomicUsize, n: usize) {
        while calls.load(Ordering::SeqCst) < n {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn a_sound_request_takes_over_the_copy_being_made() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.ape");
        fs::write(&src, b"one").unwrap();
        let (calls, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let cache = VideoCache { join: true, ..VideoCache::with_converter(dir.path().join("cache"), gated(calls.clone(), go.clone())) };
        let (first, second) = std::thread::scope(|s| {
            let first = s.spawn(|| cache.prepare(&src, &|_| {}));
            wait_for(&calls, 1);
            let second = s.spawn(|| cache.prepare(&src, &|_| {}));
            while lock(&cache.waiting).get(&cache.key(&src).unwrap()).map(|w| w.1) != Some(2) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            go.store(true, Ordering::SeqCst);
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_eq!((first, second), (Ok(()), Ok(())));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "converted once");
        assert!(lock(&cache.waiting).is_empty());
        // Video keeps its rule: the newer request replaces the older one.
        let (calls, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let video = VideoCache::with_converter(dir.path().join("vcache"), gated(calls.clone(), go.clone()));
        let (first, second) = std::thread::scope(|s| {
            let first = s.spawn(|| video.prepare(&src, &|_| {}));
            wait_for(&calls, 1);
            let second = s.spawn(|| video.prepare(&src, &|_| {}));
            let first = first.join().unwrap();
            go.store(true, Ordering::SeqCst);
            (first, second.join().unwrap())
        });
        assert_eq!((first, second), (Err(MediaError::Io("cancelled".into())), Ok(())));
    }

    #[test]
    fn a_tag_rewrite_keeps_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.ape");
        fs::write(&src, b"one").unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let cache = VideoCache { join: true, ..VideoCache::with_converter(dir.path().join("cache"), fake(calls.clone())) };
        cache.prepare(&src, &|_| {}).unwrap();
        let before = cache.version(&src).unwrap();
        fs::write(&src, b"one, tagged").unwrap();
        cache.follow(&before, &src);
        assert_eq!(fs::read(cache.file_for(&src).unwrap()).unwrap(), b"mp4");
        cache.prepare(&src, &|_| {}).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "not converted again");

        // Rewritten while its copy is being made: the copy is stored for the new version.
        let other = dir.path().join("b.ape");
        fs::write(&other, b"two").unwrap();
        let (calls, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let cache = VideoCache { join: true, ..VideoCache::with_converter(dir.path().join("cache2"), gated(calls.clone(), go.clone())) };
        let done = std::thread::scope(|s| {
            let job = s.spawn(|| cache.prepare(&other, &|_| {}));
            wait_for(&calls, 1);
            let before = cache.version(&other).unwrap();
            fs::write(&other, b"two, tagged").unwrap();
            cache.follow(&before, &other);
            go.store(true, Ordering::SeqCst);
            job.join().unwrap()
        });
        assert_eq!(done, Ok(()));
        assert_eq!(fs::read(cache.file_for(&other).unwrap()).unwrap(), b"flac");
        cache.prepare(&other, &|_| {}).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "not converted again");
    }

    #[test]
    fn failure_and_cancel_leave_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.avi");
        fs::write(&src, b"one").unwrap();
        let failing: Box<Convert> = Box::new(|_, _, _, _| Err(TranscodeError::Failed(MediaError::Unsupported("no".into()))));
        let cache = VideoCache::with_converter(dir.path().join("cache"), failing);
        assert!(matches!(cache.prepare(&src, &|_| {}), Err(MediaError::Unsupported(_))));
        let cancelling: Box<Convert> = Box::new(|_, _, _, _| Err(TranscodeError::Cancelled));
        let cache = VideoCache::with_converter(dir.path().join("cache"), cancelling);
        assert_eq!(cache.prepare(&src, &|_| {}), Err(MediaError::Io("cancelled".into())));
        assert!(!cache.file_for(&src).unwrap().exists());
        assert!(lock(&cache.waiting).is_empty());
    }

    #[test]
    fn prune_removes_oldest_and_partials() {
        let dir = tempfile::tempdir().unwrap();
        let cache = VideoCache::new(dir.path().to_path_buf());
        let old = dir.path().join("old.mp4");
        let new = dir.path().join("new.mp4");
        let part = dir.path().join("x.part.mp4");
        for p in [&old, &new, &part] {
            fs::write(p, vec![0u8; 1000]).unwrap();
        }
        let f = fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
        drop(f);
        cache.prune(1500);
        assert!(!old.exists() && !part.exists() && new.exists());
    }
}
