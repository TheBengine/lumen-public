//! Text subtitle tracks inside video files, as WebVTT. Their packets are spread over the whole
//! file, so reading one track means reading all of it (minutes for a big remux): every text track
//! of the file is extracted in that one pass, and the last few files are kept in memory. A request
//! for a file that is already being read waits for that read instead of starting another, and
//! [`SubtitleStore::cancel`] stops it (killing ffmpeg) when the viewer leaves the file.
//! No Tauri dependency.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use lru::LruCache;

use crate::error::MediaError;
use crate::scan;
use crate::transcode::TranscodeError;

/// Files whose subtitle tracks are kept in memory.
const FILES: usize = 8;

/// What one read of a file extracts.
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitlePlan {
    pub source: PathBuf,
    /// Every text subtitle stream of the file (absolute indexes).
    pub streams: Vec<u32>,
    pub duration: Option<f64>,
}

/// Plans and runs one read; [`FfmpegSubtitles`] in the app, a fake in tests.
pub trait SubtitleExtractor: Send + Sync {
    /// The file's text subtitle streams; fails when `stream` is not one of them (`NotFound`, or
    /// `Unsupported` for picture subtitles).
    fn plan(&self, source: &Path, stream: u32) -> Result<SubtitlePlan, MediaError>;
    /// WebVTT of every planned stream.
    fn extract(&self, plan: &SubtitlePlan, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<HashMap<u32, String>, TranscodeError>;
}

pub struct FfmpegSubtitles {
    /// Each read writes its files into a folder of its own in here, removed afterwards.
    temp: PathBuf,
    seq: AtomicU64,
}

impl SubtitleExtractor for FfmpegSubtitles {
    fn plan(&self, source: &Path, stream: u32) -> Result<SubtitlePlan, MediaError> {
        let probe = crate::ffmpeg::probe(source)?;
        let streams = crate::ffmpeg::text_subtitle_streams(&probe, stream)?;
        Ok(SubtitlePlan { source: source.to_path_buf(), streams, duration: probe.duration })
    }

    fn extract(&self, plan: &SubtitlePlan, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<HashMap<u32, String>, TranscodeError> {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let dir = self.temp.join(format!("{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| TranscodeError::Failed(MediaError::from(e)))?;
        let result = crate::ffmpeg::extract_subtitles(&plan.source, &plan.streams, plan.duration, &dir, cancel, progress);
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("lumen: could not remove {}: {e}", dir.display());
        }
        result
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The same file, however its path is spelled.
fn path_key(source: &Path) -> String {
    source.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// (path, size, modified): a changed file is read again.
type FileKey = (String, u64, i64);
type Tracks = Arc<HashMap<u32, Arc<String>>>;

/// One read in progress, shared by every request for the file.
struct Job {
    cancel: AtomicBool,
    result: Mutex<Option<Result<Tracks, MediaError>>>,
    done: Condvar,
}

pub struct SubtitleStore {
    cache: Mutex<LruCache<FileKey, Tracks>>,
    jobs: Mutex<HashMap<FileKey, Arc<Job>>>,
    extractor: Box<dyn SubtitleExtractor>,
}

impl SubtitleStore {
    /// Reads with ffmpeg; its temporary files go into `temp`.
    pub fn new(temp: PathBuf) -> SubtitleStore {
        SubtitleStore::with_extractor(Box::new(FfmpegSubtitles { temp, seq: AtomicU64::new(0) }))
    }

    pub fn with_extractor(extractor: Box<dyn SubtitleExtractor>) -> SubtitleStore {
        SubtitleStore {
            cache: Mutex::new(LruCache::new(NonZeroUsize::new(FILES).expect("non-zero"))),
            jobs: Mutex::new(HashMap::new()),
            extractor,
        }
    }

    fn key(source: &Path) -> Result<FileKey, MediaError> {
        let md = std::fs::metadata(source)?;
        Ok((path_key(source), md.len(), scan::modified_ms(&md)))
    }

    /// The text subtitle track `stream` (absolute index) of `source` as WebVTT. `progress` gets
    /// 0.0–1.0 when this request is the one reading the file. Fails with `Io("cancelled")` when
    /// [`cancel`](Self::cancel) stopped the read.
    pub fn get(&self, source: &Path, stream: u32, progress: &dyn Fn(f32)) -> Result<String, MediaError> {
        let key = Self::key(source)?;
        let cached = lock(&self.cache).get(&key).cloned();
        if let Some(tracks) = cached {
            if let Some(vtt) = tracks.get(&stream) {
                return Ok(vtt.as_ref().clone());
            }
        }
        // Says why a stream that is not a text subtitle track can't be had (and finds the others).
        let plan = self.extractor.plan(source, stream)?;
        let (job, reader) = {
            let mut jobs = lock(&self.jobs);
            match jobs.get(&key) {
                // A read being cancelled is not joined: this request starts a fresh one.
                Some(job) if !job.cancel.load(Ordering::Relaxed) => (job.clone(), false),
                _ => {
                    let job = Arc::new(Job { cancel: AtomicBool::new(false), result: Mutex::new(None), done: Condvar::new() });
                    jobs.insert(key.clone(), job.clone());
                    (job, true)
                }
            }
        };
        let tracks = if reader { self.read(&key, &plan, &job, progress) } else { Self::wait(&job) }?;
        tracks
            .get(&stream)
            .map(|vtt| vtt.as_ref().clone())
            .ok_or_else(|| MediaError::NotFound(format!("stream {stream} is not a text subtitle track")))
    }

    fn read(&self, key: &FileKey, plan: &SubtitlePlan, job: &Arc<Job>, progress: &dyn Fn(f32)) -> Result<Tracks, MediaError> {
        let result = match self.extractor.extract(plan, &job.cancel, progress) {
            Ok(map) => Ok(Arc::new(map.into_iter().map(|(s, vtt)| (s, Arc::new(vtt))).collect::<HashMap<_, _>>())),
            Err(TranscodeError::Cancelled) => Err(MediaError::Io("cancelled".to_string())),
            Err(TranscodeError::Failed(e)) => Err(e),
        };
        if let Ok(tracks) = &result {
            lock(&self.cache).put(key.clone(), tracks.clone());
        }
        {
            let mut jobs = lock(&self.jobs);
            if jobs.get(key).is_some_and(|j| Arc::ptr_eq(j, job)) {
                jobs.remove(key);
            }
        }
        *lock(&job.result) = Some(result.clone());
        job.done.notify_all();
        result
    }

    fn wait(job: &Job) -> Result<Tracks, MediaError> {
        let mut result = lock(&job.result);
        loop {
            if let Some(r) = result.as_ref() {
                return r.clone();
            }
            result = job.done.wait(result).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Stops a read of `source` that is running (every request waiting for it fails with
    /// `Io("cancelled")`). Unknown files are ignored.
    pub fn cancel(&self, source: &Path) {
        let who = path_key(source);
        for (key, job) in lock(&self.jobs).iter() {
            if key.0 == who {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    /// Streams 2 and 3 are text, 4 is a picture track; `slow` waits for cancel or `release`.
    struct Fake {
        plans: Arc<AtomicUsize>,
        reads: Arc<AtomicUsize>,
        slow: bool,
        release: Arc<AtomicBool>,
    }

    impl SubtitleExtractor for Fake {
        fn plan(&self, source: &Path, stream: u32) -> Result<SubtitlePlan, MediaError> {
            self.plans.fetch_add(1, Ordering::SeqCst);
            match stream {
                2 | 3 => Ok(SubtitlePlan { source: source.to_path_buf(), streams: vec![2, 3], duration: Some(10.0) }),
                4 => Err(MediaError::Unsupported("PGS subtitles are pictures".into())),
                _ => Err(MediaError::NotFound("no such stream".into())),
            }
        }

        fn extract(&self, plan: &SubtitlePlan, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<HashMap<u32, String>, TranscodeError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.slow {
                for _ in 0..1000 {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(TranscodeError::Cancelled);
                    }
                    if self.release.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            progress(1.0);
            Ok(plan.streams.iter().map(|s| (*s, format!("WEBVTT\n\n{s}"))).collect())
        }
    }

    struct Setup {
        _dir: tempfile::TempDir,
        src: PathBuf,
        store: SubtitleStore,
        plans: Arc<AtomicUsize>,
        reads: Arc<AtomicUsize>,
        release: Arc<AtomicBool>,
    }

    fn setup(slow: bool) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("movie.mkv");
        std::fs::write(&src, b"one").unwrap();
        let plans = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(AtomicBool::new(false));
        let store = SubtitleStore::with_extractor(Box::new(Fake { plans: plans.clone(), reads: reads.clone(), slow, release: release.clone() }));
        Setup { _dir: dir, src, store, plans, reads, release }
    }

    /// Waits until `counter` reached `n`, then a little longer (the request then joins the read).
    fn wait_for(counter: &AtomicUsize, n: usize) {
        while counter.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    #[test]
    fn one_read_serves_every_track_of_the_file() {
        let Setup { _dir: _guard, src, store, reads, .. } = setup(false);
        let seen = Mutex::new(Vec::new());
        assert_eq!(store.get(&src, 2, &|p| lock(&seen).push(p)).unwrap(), "WEBVTT\n\n2");
        assert_eq!(*lock(&seen), vec![1.0]);
        // Switching to the other track is served from memory.
        assert_eq!(store.get(&src, 3, &|_| {}).unwrap(), "WEBVTT\n\n3");
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(matches!(store.get(&src, 4, &|_| {}), Err(MediaError::Unsupported(_))));
        assert!(matches!(store.get(&src, 9, &|_| {}), Err(MediaError::NotFound(_))));
        // A changed file is read again.
        std::fs::write(&src, b"changed").unwrap();
        store.get(&src, 2, &|_| {}).unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert!(lock(&store.jobs).is_empty());
    }

    #[test]
    fn requests_during_a_read_wait_for_it() {
        let Setup { _dir: _guard, src, store, plans, reads, release, .. } = setup(true);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| store.get(&src, 2, &|_| {}));
            wait_for(&reads, 1);
            let second = scope.spawn(|| store.get(&src, 3, &|_| {}));
            let third = scope.spawn(|| store.get(&src, 2, &|_| {}));
            wait_for(&plans, 3);
            release.store(true, Ordering::Relaxed);
            assert_eq!(first.join().unwrap().unwrap(), "WEBVTT\n\n2");
            assert_eq!(second.join().unwrap().unwrap(), "WEBVTT\n\n3");
            assert_eq!(third.join().unwrap().unwrap(), "WEBVTT\n\n2");
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancel_stops_the_read_for_everyone_waiting() {
        let Setup { _dir: _guard, src, store, plans, reads, .. } = setup(true);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| store.get(&src, 2, &|_| {}));
            wait_for(&reads, 1);
            let second = scope.spawn(|| store.get(&src, 3, &|_| {}));
            wait_for(&plans, 2);
            // The same file, spelled differently.
            store.cancel(&PathBuf::from(src.to_string_lossy().to_uppercase().replace('\\', "/")));
            assert_eq!(first.join().unwrap(), Err(MediaError::Io("cancelled".into())));
            assert_eq!(second.join().unwrap(), Err(MediaError::Io("cancelled".into())));
        });
        assert!(lock(&store.jobs).is_empty());
        assert!(lock(&store.cache).is_empty());
    }

    #[test]
    fn a_request_after_cancel_starts_a_fresh_read() {
        let Setup { _dir: _guard, src, store, reads, release, .. } = setup(true);
        std::thread::scope(|scope| {
            let old = scope.spawn(|| store.get(&src, 2, &|_| {}));
            wait_for(&reads, 1);
            store.cancel(&src);
            let fresh = scope.spawn(|| store.get(&src, 2, &|_| {}));
            assert_eq!(old.join().unwrap(), Err(MediaError::Io("cancelled".into())));
            wait_for(&reads, 2);
            release.store(true, Ordering::Relaxed);
            assert_eq!(fresh.join().unwrap().unwrap(), "WEBVTT\n\n2");
        });
    }
}
