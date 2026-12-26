//! Seek-bar preview frames: at most one decode per video at a time, and only the newest request
//! is worth finishing. A request that is overtaken while it waits is dropped before it decodes; an
//! FFmpeg decode that is overtaken is killed. Videos Media Foundation could not decode are
//! remembered, so it is not tried again for every frame, and so are those FFmpeg reads sooner. No Tauri dependency.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The same file, however its path is spelled.
fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

#[derive(Default)]
struct Slot {
    /// Number of the newest request for the video.
    newest: AtomicU64,
    /// Held while a frame of the video is decoded.
    running: Mutex<()>,
}

#[derive(Default)]
pub struct FrameJobs {
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    /// (path, modified) of videos Media Foundation could not decode.
    mf_failed: Mutex<HashSet<(String, i64)>>,
    /// (path, modified) of the videos asked about: whether FFmpeg reads their frames sooner.
    ffmpeg_first: Mutex<HashMap<(String, i64), bool>>,
}

impl FrameJobs {
    pub fn new() -> FrameJobs {
        FrameJobs::default()
    }

    /// Runs `work` for a frame of `path` once no other frame of it is being decoded. `None` when a
    /// newer request for the same video came in meanwhile (this frame is no longer wanted). `work`
    /// gets a check that turns true as soon as a newer request comes in.
    pub fn run<T>(&self, path: &Path, work: impl FnOnce(&dyn Fn() -> bool) -> T) -> Option<T> {
        let slot = lock(&self.slots).entry(path_key(path)).or_default().clone();
        let me = slot.newest.fetch_add(1, Ordering::SeqCst) + 1;
        let _running = lock(&slot.running);
        let overtaken = || slot.newest.load(Ordering::SeqCst) != me;
        if overtaken() {
            return None;
        }
        Some(work(&overtaken))
    }

    /// Whether Media Foundation already failed on this version of `path`.
    pub fn mf_failed(&self, path: &Path, modified_ms: i64) -> bool {
        lock(&self.mf_failed).contains(&(path_key(path), modified_ms))
    }

    /// Whether FFmpeg goes first on this version of `path`; `find_out` is asked once.
    pub fn ffmpeg_first(&self, path: &Path, modified_ms: i64, find_out: impl FnOnce() -> bool) -> bool {
        let key = (path_key(path), modified_ms);
        if let Some(&known) = lock(&self.ffmpeg_first).get(&key) {
            return known;
        }
        // Not under the lock: opening a video takes a while.
        let first = find_out();
        lock(&self.ffmpeg_first).insert(key, first);
        first
    }

    pub fn set_mf_failed(&self, path: &Path, modified_ms: i64) {
        lock(&self.mf_failed).insert((path_key(path), modified_ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    #[test]
    fn a_newer_request_stops_the_running_one_and_skips_the_waiting_ones() {
        let jobs = FrameJobs::new();
        let path = PathBuf::from("C:\\v\\movie.mkv");
        let started = AtomicBool::new(false);
        let finish = AtomicBool::new(false);
        let newest = || lock(&jobs.slots)[&path_key(&path)].newest.load(Ordering::SeqCst);
        let wait_until = |done: &dyn Fn() -> bool| {
            while !done() {
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        std::thread::scope(|scope| {
            // The first decode sees that it was overtaken (an FFmpeg decode stops there).
            let first = scope.spawn(|| {
                jobs.run(&path, |overtaken| {
                    started.store(true, Ordering::SeqCst);
                    wait_until(&|| finish.load(Ordering::SeqCst));
                    if overtaken() {
                        "stopped"
                    } else {
                        "finished"
                    }
                })
            });
            wait_until(&|| started.load(Ordering::SeqCst));
            // The second waits behind it and is overtaken by the third before it can start.
            let second = scope.spawn(|| jobs.run(&path, |_| "second"));
            wait_until(&|| newest() >= 2);
            let third = scope.spawn(|| jobs.run(Path::new("c:/v/MOVIE.mkv"), |overtaken| if overtaken() { "overtaken" } else { "third" }));
            wait_until(&|| newest() >= 3);
            finish.store(true, Ordering::SeqCst);
            assert_eq!(first.join().unwrap(), Some("stopped"));
            assert_eq!(second.join().unwrap(), None);
            assert_eq!(third.join().unwrap(), Some("third"));
        });
        // Another video has a slot of its own.
        assert_eq!(jobs.run(Path::new("C:\\v\\other.mkv"), |_| 1), Some(1));
    }

    #[test]
    fn remembers_where_media_foundation_failed() {
        let jobs = FrameJobs::new();
        let path = Path::new("C:\\v\\movie.mkv");
        assert!(!jobs.mf_failed(path, 5));
        assert!(jobs.ffmpeg_first(path, 5, || true));
        assert!(jobs.ffmpeg_first(path, 5, || panic!("already known")));
        assert!(!jobs.ffmpeg_first(path, 6, || false));
        jobs.set_mf_failed(path, 5);
        assert!(jobs.mf_failed(Path::new("c:/v/movie.MKV"), 5));
        // A changed file is tried again.
        assert!(!jobs.mf_failed(path, 6));
    }
}
