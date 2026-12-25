//! Decoded sound tracks the webview cannot play (AC-3, E-AC-3, DTS, TrueHD, ...), kept on disk
//! with every channel. Lossy sources become one Opus-in-WebM sidecar file, decoded whole before it
//! plays. Lossless sources (gigabytes, a minute or more to decode) play at once as a WAV made on
//! request (see `sound_stream`) while their store file (`.lsnd`) fills up in the background; FLAC
//! sidecars made by earlier versions are still played as they are.
//! Keyed by file + size + modified time + stream. A newer request for the same file (any track)
//! cancels the older one, which kills its ffmpeg. No Tauri dependency.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use crate::error::MediaError;
use crate::ffmpeg::SoundPlan;
use crate::scan;
use crate::sound_stream::{FfmpegSource, PcmSource, Session, Store};
use crate::thumbs::cache_key;
use crate::transcode::TranscodeError;

/// Extensions a sidecar file (decoded whole, served as it is) can have.
const FILE_EXTS: [&str; 2] = ["flac", "webm"];
/// Extensions of everything the cache holds: the sidecar files and the stores of lossless tracks,
/// which count and are pruned like them whether they are complete or not.
pub const EXTS: [&str; 3] = ["flac", "webm", crate::sound_stream::EXT];
/// A session nobody prepared (a late request after the viewer left) is dropped after this long unused.
const STALE: Duration = Duration::from_secs(60);
/// Part of the cache key: sidecars made before a track's start delay was written into them
/// (version 1) are not reused.
const VERSION: u32 = 2;

/// Plans and runs one decode; [`FfmpegSound`] in the app, a fake in tests.
pub trait SoundEncoder: Send + Sync {
    fn plan(&self, source: &Path, stream: u32) -> Result<SoundPlan, MediaError>;
    fn encode(&self, plan: &SoundPlan, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError>;
}

pub struct FfmpegSound;

impl SoundEncoder for FfmpegSound {
    fn plan(&self, source: &Path, stream: u32) -> Result<SoundPlan, MediaError> {
        crate::ffmpeg::plan_sound(source, stream)
    }

    fn encode(&self, plan: &SoundPlan, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
        crate::ffmpeg::decode_sound(plan, target, cancel, progress)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How a prepared track is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prepared {
    /// A finished sidecar file.
    File,
    /// A WAV made on request while the track is decoded (`sound_stream`).
    Stream,
}

fn touch(file: &Path) {
    // Mark as used now, so pruning removes the least recently played first.
    if let Err(e) = fs::File::options().write(true).open(file).and_then(|f| f.set_modified(SystemTime::now())) {
        eprintln!("lumen: could not touch {}: {e}", file.display());
    }
}

/// The same file, however its path is spelled.
fn path_key(source: &Path) -> String {
    source.to_string_lossy().replace('/', "\\").to_lowercase()
}

pub struct SoundCache {
    dir: PathBuf,
    /// Source path -> cancel flag of the newest request for that file.
    waiting: Mutex<HashMap<String, Arc<AtomicBool>>>,
    encoder: Box<dyn SoundEncoder>,
    /// Makes partial file names unique, so a cancelled decode never collides with its successor.
    seq: AtomicU64,
    /// Total size the sidecars are pruned to after each decode (lossless ones are gigabytes).
    max_bytes: Option<u64>,
    /// Source path -> the sidecar last prepared for it (playing, so never pruned) until
    /// [`cancel`](Self::cancel) says the viewer left the file.
    active: Arc<Mutex<HashMap<String, PathBuf>>>,
    /// Decodes lossless tracks to PCM.
    pcm: Arc<dyn PcmSource>,
    /// (Source path, stream) -> the track being played as a stream.
    sessions: Mutex<HashMap<(String, u32), Arc<Session>>>,
    /// Held while sessions are opened and closed: one store file never has two writers.
    lifecycle: Mutex<()>,
}

impl SoundCache {
    pub fn new(dir: PathBuf) -> SoundCache {
        SoundCache::with_encoder(dir, Box::new(FfmpegSound))
    }

    pub fn with_encoder(dir: PathBuf, encoder: Box<dyn SoundEncoder>) -> SoundCache {
        SoundCache {
            dir,
            waiting: Mutex::new(HashMap::new()),
            encoder,
            seq: AtomicU64::new(0),
            max_bytes: None,
            active: Arc::new(Mutex::new(HashMap::new())),
            pcm: Arc::new(FfmpegSource),
            sessions: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(()),
        }
    }

    /// Decodes lossless tracks with `pcm` instead of ffmpeg (tests).
    pub fn with_pcm_source(self, pcm: Arc<dyn PcmSource>) -> SoundCache {
        SoundCache { pcm, ..self }
    }

    /// Keeps the sidecars within `max_bytes` after every decode as well, not only at start.
    pub fn with_max_bytes(self, max_bytes: u64) -> SoundCache {
        SoundCache { max_bytes: Some(max_bytes), ..self }
    }

    fn key(source: &Path, stream: u32) -> Result<String, MediaError> {
        let md = fs::metadata(source)?;
        Ok(format!("{}-s{stream}v{VERSION}", cache_key(source, md.len(), scan::modified_ms(&md))))
    }

    /// Where the sidecar of `stream` of `source` (as it is on disk now) with extension `ext` lives.
    pub fn target_for(&self, source: &Path, stream: u32, ext: &str) -> Result<PathBuf, MediaError> {
        Ok(self.dir.join(format!("{}.{ext}", Self::key(source, stream)?)))
    }

    /// The finished sidecar of `stream` of `source`, if there is one.
    pub fn file_for(&self, source: &Path, stream: u32) -> Result<Option<PathBuf>, MediaError> {
        let key = Self::key(source, stream)?;
        Ok(FILE_EXTS.iter().map(|ext| self.dir.join(format!("{key}.{ext}"))).find(|p| p.is_file()))
    }

    /// Where the store of `stream` of `source` (a lossless track played as a stream) lives.
    pub fn store_for(&self, source: &Path, stream: u32) -> Result<PathBuf, MediaError> {
        self.target_for(source, stream, crate::sound_stream::EXT)
    }

    /// Makes sure sound track `stream` (absolute stream index) of `source` can be played, and says
    /// how. A lossy track's sidecar file is decoded first (`progress` gets 0.0–1.0 meanwhile); a
    /// lossless track is ready at once and its store is filled in the background from then on.
    /// Fails with `Io("cancelled")` when [`cancel`](Self::cancel) or a newer request for the same
    /// file stopped it.
    pub fn prepare(&self, source: &Path, stream: u32, progress: &dyn Fn(f32)) -> Result<Prepared, MediaError> {
        let who = path_key(source);
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(older) = lock(&self.waiting).insert(who.clone(), cancel.clone()) {
            older.store(true, Ordering::Relaxed);
        }
        // Another track of the file that was playing as a stream is not needed any more.
        self.close_sessions(&who, Some(stream));
        let result = self.prepare_one(source, stream, &who, &cancel, progress);
        {
            let mut waiting = lock(&self.waiting);
            if waiting.get(&who).is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                waiting.remove(&who);
            }
        }
        let (file, fresh, how) = result?;
        lock(&self.active).insert(who, file);
        if fresh {
            if let Some(max) = self.max_bytes {
                prune_keeping_active(&self.dir, max, &self.active);
            }
        }
        Ok(how)
    }

    /// What plays the track (the sidecar file, or the store of a stream), whether a sidecar was
    /// decoded just now, and how it is played.
    fn prepare_one(&self, source: &Path, stream: u32, who: &str, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(PathBuf, bool, Prepared), MediaError> {
        let cancelled = || MediaError::Io("cancelled".to_string());
        if let Some(file) = self.file_for(source, stream)? {
            touch(&file);
            self.close_sessions(who, None);
            return Ok((file, false, Prepared::File));
        }
        let key = Self::key(source, stream)?;
        let store_path = self.dir.join(format!("{key}.{}", crate::sound_stream::EXT));
        // The same track of the same file again (the viewer came back to it): go on with its
        // session. One that only a late request opened has no store to fill and is replaced below.
        let open = lock(&self.sessions).get(&(who.to_string(), stream)).filter(|s| s.key() == key && s.is_prepared()).cloned();
        if let Some(session) = open {
            self.start(&session);
            return Ok((store_path, false, Prepared::Stream));
        }
        let plan = self.encoder.plan(source, stream)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        fs::create_dir_all(&self.dir)?;
        if let Some(pcm) = &plan.pcm {
            let _one = lock(&self.lifecycle);
            // A session of an older version of the file, or one a late request opened, goes first.
            if let Some(old) = lock(&self.sessions).remove(&(who.to_string(), stream)) {
                old.close();
            }
            // Without a store (the disk is full, say) the track still plays; nothing is kept.
            let store = match Store::open(&store_path, crate::sound_stream::Format::of(pcm), pcm.frames, true) {
                Ok(store) => store.map(Arc::new),
                Err(e) => {
                    eprintln!("lumen: the sound store {} can't be used: {e}", store_path.display());
                    None
                }
            };
            if store.is_some() {
                touch(&store_path);
            }
            let session = Session::open(key, plan, store, self.pcm.clone())?;
            lock(&self.sessions).insert((who.to_string(), stream), session.clone());
            // Not pruned from here on, also by the pruning its own fill ends with.
            lock(&self.active).insert(who.to_string(), store_path.clone());
            self.start(&session);
            return Ok((store_path, false, Prepared::Stream));
        }
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let part = self.dir.join(format!("{key}.{}-{n}.part.{}", std::process::id(), plan.ext));
        let file = self.dir.join(format!("{key}.{}", plan.ext));
        let result = match self.encoder.encode(&plan, &part, cancel, progress) {
            Ok(()) => fs::rename(&part, &file).map(|()| (file, true, Prepared::File)).map_err(MediaError::from),
            Err(TranscodeError::Cancelled) => Err(cancelled()),
            Err(TranscodeError::Failed(e)) => Err(e),
        };
        if result.is_err() {
            match fs::remove_file(&part) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => eprintln!("lumen: could not remove partial {}: {e}", part.display()),
            }
        }
        result
    }

    /// Stops a decode of any track of `source` that is waiting or running, and lets its sidecar be
    /// pruned again (the viewer left the file or went back to the file's own sound). Unknown files
    /// are ignored.
    pub fn cancel(&self, source: &Path) {
        let who = path_key(source);
        if let Some(c) = lock(&self.waiting).get(&who) {
            c.store(true, Ordering::Relaxed);
        }
        lock(&self.active).remove(&who);
        self.close_sessions(&who, None);
    }

    /// Starts (or goes on with) the background fill of a session's store; once the store is
    /// complete the cache is brought back within its size.
    fn start(&self, session: &Arc<Session>) {
        let (dir, max, active) = (self.dir.clone(), self.max_bytes, self.active.clone());
        session.prepare(Box::new(move || {
            if let Some(max) = max {
                prune_keeping_active(&dir, max, &active);
            }
        }));
    }

    /// Closes the stream sessions of the file `who` (all but track `keep`'s), and any session
    /// nobody has used for a while: their decoders stop, what their stores hold stays.
    fn close_sessions(&self, who: &str, keep: Option<u32>) {
        let _one = lock(&self.lifecycle);
        let closing: Vec<Arc<Session>> = {
            let mut sessions = lock(&self.sessions);
            let keys: Vec<(String, u32)> = sessions
                .iter()
                .filter(|((path, stream), s)| if path == who { keep != Some(*stream) } else { s.is_stale(STALE) })
                .map(|(k, _)| k.clone())
                .collect();
            keys.iter().filter_map(|k| sessions.remove(k)).collect()
        };
        for session in closing {
            session.close();
        }
    }

    /// The session that serves `stream` of `source` as a WAV. The one the player prepared; else
    /// (a request that comes after the viewer left, or from a second view of the file) one that
    /// only plays: it fills no store and its decoders end when they are not read. `None` when the
    /// track is not played as a stream.
    pub fn session_for(&self, source: &Path, stream: u32) -> Result<Option<Arc<Session>>, MediaError> {
        let who = (path_key(source), stream);
        let key = Self::key(source, stream)?;
        if let Some(s) = lock(&self.sessions).get(&who).filter(|s| s.key() == key) {
            return Ok(Some(s.clone()));
        }
        let plan = self.encoder.plan(source, stream)?;
        let Some(pcm) = &plan.pcm else { return Ok(None) };
        let _one = lock(&self.lifecycle);
        if let Some(s) = lock(&self.sessions).get(&who).filter(|s| s.key() == key) {
            return Ok(Some(s.clone()));
        }
        let store_path = self.dir.join(format!("{key}.{}", crate::sound_stream::EXT));
        let store = match Store::open(&store_path, crate::sound_stream::Format::of(pcm), pcm.frames, false) {
            Ok(store) => store.map(Arc::new),
            Err(e) => {
                eprintln!("lumen: the sound store {} can't be used: {e}", store_path.display());
                None
            }
        };
        let session = Session::open(key, plan, store, self.pcm.clone())?;
        if let Some(old) = lock(&self.sessions).insert(who, session.clone()) {
            old.close();
        }
        Ok(Some(session))
    }

    /// Deletes the least recently played sidecars until the total is at most `max_bytes`, and any
    /// partial file a crash left behind.
    pub fn prune(&self, max_bytes: u64) {
        crate::video_cache::prune_dir(&self.dir, &EXTS, max_bytes);
    }
}

/// Brings the cache in `dir` back within `max_bytes`, sparing what plays.
fn prune_keeping_active(dir: &Path, max_bytes: u64, active: &Mutex<HashMap<String, PathBuf>>) {
    let keep: Vec<PathBuf> = lock(active).values().cloned().collect();
    crate::video_cache::prune_dir_keeping(dir, &EXTS, max_bytes, &keep);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ffmpeg::PcmPlan;
    use crate::sound_stream::tests::{read_pcm, track, wait_until, FakeSource, STEREO};
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    /// The lossless fake track's length in frames (2 minutes, 23 MB).
    pub(crate) const TRACK: u64 = 120 * 48_000;

    /// Writes "ext" bytes; waits for cancel when `slow` is set.
    struct Fake {
        calls: Arc<AtomicUsize>,
        slow: bool,
    }

    impl SoundEncoder for Fake {
        fn plan(&self, source: &Path, stream: u32) -> Result<SoundPlan, MediaError> {
            if stream == 99 {
                return Err(MediaError::NotFound("no such stream".into()));
            }
            // Streams 5 and up are lossless: played as a stream.
            let pcm = (stream >= 5).then_some(PcmPlan { rate: 48_000, channels: 2, bits: 16, mask: 0x3, lead: 0.0, frames: TRACK });
            Ok(SoundPlan {
                source: source.to_path_buf(),
                stream,
                ext: if stream == 1 || stream >= 5 { "flac" } else { "webm" },
                codec_args: Vec::new(),
                duration: Some(1.0),
                pcm,
            })
        }

        fn encode(&self, plan: &SoundPlan, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            fs::write(target, plan.ext).unwrap();
            if self.slow {
                for _ in 0..500 {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(TranscodeError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                panic!("never cancelled");
            }
            progress(0.5);
            Ok(())
        }
    }

    fn setup(slow: bool) -> (tempfile::TempDir, PathBuf, SoundCache, Arc<AtomicUsize>) {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("movie.mkv");
        fs::write(&src, b"one").unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let cache = SoundCache::with_encoder(dir.path().join("sound"), Box::new(Fake { calls: calls.clone(), slow }));
        (dir, src, cache, calls)
    }

    #[test]
    fn decodes_once_per_stream_with_its_own_extension() {
        let (dir, src, cache, calls) = setup(false);
        assert_eq!(cache.file_for(&src, 1).unwrap(), None);
        let seen = Mutex::new(Vec::new());
        cache.prepare(&src, 1, &|p| lock(&seen).push(p)).unwrap();
        cache.prepare(&src, 1, &|_| {}).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(*lock(&seen), vec![0.5]);
        let flac = cache.file_for(&src, 1).unwrap().unwrap();
        assert_eq!(flac, cache.target_for(&src, 1, "flac").unwrap());
        assert_eq!(fs::read(&flac).unwrap(), b"flac");
        cache.prepare(&src, 2, &|_| {}).unwrap();
        assert_eq!(cache.file_for(&src, 2).unwrap().unwrap().extension().unwrap(), "webm");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // A changed file gets new sidecars.
        fs::write(&src, b"longer").unwrap();
        assert_eq!(cache.file_for(&src, 1).unwrap(), None);
        assert!(matches!(cache.prepare(&src, 99, &|_| {}), Err(MediaError::NotFound(_))));
        assert!(matches!(cache.prepare(&dir.path().join("nope.mkv"), 1, &|_| {}), Err(MediaError::NotFound(_))));
        // Only finished sidecars are left in the folder.
        let names: Vec<String> = fs::read_dir(dir.path().join("sound")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.contains(".part.")), "{names:?}");
        assert!(lock(&cache.waiting).is_empty());
    }

    #[test]
    fn cancel_stops_a_running_decode_and_leaves_nothing() {
        let (_dir, src, cache, calls) = setup(true);
        std::thread::scope(|scope| {
            let older = scope.spawn(|| cache.prepare(&src, 2, &|_| {}));
            while calls.load(Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            // The same file, spelled differently.
            cache.cancel(&PathBuf::from(src.to_string_lossy().to_uppercase().replace('\\', "/")));
            assert_eq!(older.join().unwrap(), Err(MediaError::Io("cancelled".into())));
        });
        assert_eq!(cache.file_for(&src, 2).unwrap(), None);
        let names: Vec<_> = fs::read_dir(&cache.dir).unwrap().collect();
        assert!(names.is_empty(), "{names:?}");
        assert!(lock(&cache.waiting).is_empty());
    }

    #[test]
    fn prepare_of_another_track_cancels_the_running_one() {
        let (_dir, src, cache, calls) = setup(true);
        std::thread::scope(|scope| {
            let older = scope.spawn(|| cache.prepare(&src, 2, &|_| {}));
            while calls.load(Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            // A hit for track 1 is served at once and still cancels the running decode of track 2.
            let hit = cache.target_for(&src, 1, "flac").unwrap();
            fs::write(&hit, b"flac").unwrap();
            cache.prepare(&src, 1, &|_| {}).unwrap();
            assert_eq!(older.join().unwrap(), Err(MediaError::Io("cancelled".into())));
        });
        assert_eq!(cache.file_for(&src, 2).unwrap(), None);
    }

    #[test]
    fn each_decode_keeps_the_cache_within_its_size_and_spares_what_plays() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let sound = dir.path().join("sound");
        let cache = SoundCache::with_encoder(sound.clone(), Box::new(Fake { calls, slow: false })).with_max_bytes(6);
        let (a, b) = (dir.path().join("a.mkv"), dir.path().join("b.mkv"));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        fs::create_dir_all(&sound).unwrap();
        // Old sidecars of other films, and a partial file another decode is writing.
        let old = sound.join("old-s1v2.flac");
        let part = sound.join("x-s3v2.1-0.part.webm");
        fs::write(&old, vec![0u8; 100]).unwrap();
        fs::write(&part, vec![0u8; 100]).unwrap();
        let f = fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        drop(f);
        cache.prepare(&a, 1, &|_| {}).unwrap();
        let a_file = cache.file_for(&a, 1).unwrap().unwrap();
        assert!(!old.exists() && part.exists() && a_file.exists());
        // `a` is still playing while `b` is prepared: both stay, although together they are over the size.
        cache.prepare(&b, 2, &|_| {}).unwrap();
        let b_file = cache.file_for(&b, 2).unwrap().unwrap();
        assert!(a_file.exists() && b_file.exists());
        // Once the viewer left `a`, the next decode may prune it.
        cache.cancel(&a);
        cache.prepare(&b, 1, &|_| {}).unwrap();
        assert!(!a_file.exists() && cache.file_for(&b, 1).unwrap().is_some());
    }

    /// A cache whose lossless tracks (streams 5 and up of any file) are decoded by a fake: the
    /// cache, its decoder, the film.
    pub(crate) fn streaming(dir: &Path, slow: Duration) -> (SoundCache, Arc<FakeSource>, PathBuf) {
        let src = dir.join("film.mkv");
        fs::write(&src, b"film").unwrap();
        let pcm = Arc::new(FakeSource { delay: slow, ..FakeSource::new(STEREO, TRACK) });
        let cache = SoundCache::with_encoder(dir.join("sound"), Box::new(Fake { calls: Arc::new(AtomicUsize::new(0)), slow: false })).with_pcm_source(pcm.clone());
        (cache, pcm, src)
    }

    fn stored(cache: &SoundCache, src: &Path, stream: u32) -> u64 {
        let key = (path_key(src), stream);
        lock(&cache.sessions).get(&key).and_then(|s| s.store().map(|store| store.frames())).unwrap_or(0)
    }

    #[test]
    fn a_lossless_track_is_ready_at_once_and_stored_while_it_plays() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, pcm, src) = streaming(dir.path(), Duration::ZERO);
        // Nothing to play as a stream before the player asked: a lossy track never is.
        assert!(cache.session_for(&src, 2).unwrap().is_none());
        let reported = AtomicUsize::new(0);
        assert_eq!(cache.prepare(&src, 5, &|_| _ = reported.fetch_add(1, Ordering::SeqCst)).unwrap(), Prepared::Stream);
        // No waiting, so no progress; no sidecar file either, the route serves the session.
        assert_eq!(reported.load(Ordering::SeqCst), 0);
        assert_eq!(cache.file_for(&src, 5).unwrap(), None);
        let session = cache.session_for(&src, 5).unwrap().unwrap();
        assert!(session.is_prepared());
        assert!(read_pcm(&session, 4000, 12_000) == track(&STEREO, 1000, 3000));
        // The store fills up in the background, complete in the end.
        let store = cache.store_for(&src, 5).unwrap();
        wait_until("the track is stored", || session.store().is_some_and(|s| s.is_complete()));
        assert!(store.is_file());
        // Asking again (the player came back to the track) goes on with the same session.
        assert_eq!(cache.prepare(&src, 5, &|_| {}).unwrap(), Prepared::Stream);
        assert!(Arc::ptr_eq(&session, &cache.session_for(&src, 5).unwrap().unwrap()));
        // The viewer leaves: the session is gone, the store stays and plays next time without a decoder.
        cache.cancel(&src);
        assert!(lock(&cache.sessions).is_empty() && lock(&cache.active).is_empty());
        let decodes = pcm.starts().len();
        assert_eq!(cache.prepare(&src, 5, &|_| {}).unwrap(), Prepared::Stream);
        let again = cache.session_for(&src, 5).unwrap().unwrap();
        let end = TRACK * 4;
        assert!(read_pcm(&again, end - 8000, end) == track(&STEREO, TRACK - 2000, TRACK));
        assert_eq!(pcm.starts().len(), decodes);
        // A sidecar file an earlier version made for the track is played as it is.
        cache.cancel(&src);
        fs::write(cache.target_for(&src, 5, "flac").unwrap(), b"flac").unwrap();
        assert_eq!(cache.prepare(&src, 5, &|_| {}).unwrap(), Prepared::File);
        assert!(lock(&cache.sessions).is_empty());
    }

    #[test]
    fn leaving_or_switching_tracks_stops_the_decoders_and_keeps_what_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        // A decoder at 17 times the playing speed: the fill is far from the track's end for seconds.
        let (cache, pcm, src) = streaming(dir.path(), Duration::from_millis(10));
        assert_eq!(cache.prepare(&src, 5, &|_| {}).unwrap(), Prepared::Stream);
        let first = cache.session_for(&src, 5).unwrap().unwrap();
        // The player reads the start (the fill's first blocks) and seeks to near the end, which
        // is not stored yet: a decoder from there.
        assert!(read_pcm(&first, 0, 4000) == track(&STEREO, 0, 1000));
        let late = TRACK - 100_000;
        assert!(read_pcm(&first, late * 4, late * 4 + 4000) == track(&STEREO, late, late + 1000));
        assert_eq!(*lock(&pcm.opened), [(0, true), (late, false)]);
        assert!(stored(&cache, &src, 5) > 0 && stored(&cache, &src, 5) < late);
        // Another lossless track of the film: the first one's fill and decoder stop.
        assert_eq!(cache.prepare(&src, 6, &|_| {}).unwrap(), Prepared::Stream);
        assert_eq!(pcm.stopped.load(Ordering::Relaxed), 2);
        let keys: Vec<u32> = lock(&cache.sessions).keys().map(|k| k.1).collect();
        assert_eq!(keys, [6]);
        // What was stored of the first is still there; what plays is the second's store.
        let (store5, store6) = (cache.store_for(&src, 5).unwrap(), cache.store_for(&src, 6).unwrap());
        assert!(store5.is_file() && store6.is_file());
        assert_eq!(lock(&cache.active).get(&path_key(&src)), Some(&store6));
        // Leaving the film stops the second track's fill too.
        wait_until("the second fill decodes", || pcm.starts().len() == 3);
        cache.cancel(&src);
        assert_eq!(pcm.stopped.load(Ordering::Relaxed), 3);
        assert!(lock(&cache.sessions).is_empty() && lock(&cache.active).is_empty());
        // Coming back goes on where the store ends instead of starting over.
        assert_eq!(cache.prepare(&src, 5, &|_| {}).unwrap(), Prepared::Stream);
        let back = cache.session_for(&src, 5).unwrap().unwrap();
        let had = back.store().unwrap().frames();
        assert!(had > 0);
        wait_until("the fill goes on", || pcm.starts().len() == 4);
        let resumed = pcm.starts()[3];
        assert!(resumed > 0 && resumed < had, "{resumed} {had}");
        wait_until("more is stored", || back.store().unwrap().frames() > had);
        assert!(read_pcm(&back, had * 4 - 4000, had * 4 + 4000) == track(&STEREO, had - 1000, had + 1000));
        cache.cancel(&src);
    }

    #[test]
    fn a_late_request_plays_without_being_prepared_and_a_changed_file_starts_anew() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, pcm, src) = streaming(dir.path(), Duration::ZERO);
        // The route is asked without `prepare` (the viewer already left, or a second view).
        let late = cache.session_for(&src, 5).unwrap().unwrap();
        assert!(!late.is_prepared() && late.store().is_none());
        assert!(read_pcm(&late, 0, 4000) == track(&STEREO, 0, 1000));
        assert!(!cache.store_for(&src, 5).unwrap().exists());
        // Only the decoder that plays ran, never a fill.
        assert_eq!(*lock(&pcm.opened), [(0, false)]);
        // The player asks after all: a prepared session with a store takes its place.
        assert_eq!(cache.prepare(&src, 5, &|_| {}).unwrap(), Prepared::Stream);
        let prepared = cache.session_for(&src, 5).unwrap().unwrap();
        assert!(!Arc::ptr_eq(&late, &prepared) && prepared.is_prepared() && prepared.store().is_some());
        // The film is replaced by another version: its sessions and stores are another key's.
        let old_store = cache.store_for(&src, 5).unwrap();
        fs::write(&src, b"another cut").unwrap();
        let new = cache.session_for(&src, 5).unwrap().unwrap();
        assert!(!Arc::ptr_eq(&prepared, &new));
        assert_ne!(cache.store_for(&src, 5).unwrap(), old_store);
        assert!(matches!(cache.session_for(&dir.path().join("gone.mkv"), 5), Err(MediaError::NotFound(_))));
        cache.cancel(&src);
    }

    #[test]
    fn a_part_stored_track_counts_and_is_pruned_like_a_sidecar_but_not_while_it_plays() {
        let dir = tempfile::tempdir().unwrap();
        let sound = dir.path().join("sound");
        let pcm = Arc::new(FakeSource { delay: Duration::from_millis(2), ..FakeSource::new(STEREO, TRACK) });
        let cache = SoundCache::with_encoder(sound.clone(), Box::new(Fake { calls: Arc::new(AtomicUsize::new(0)), slow: false }))
            .with_pcm_source(pcm.clone())
            .with_max_bytes(1000);
        let (a, b) = (dir.path().join("a.mkv"), dir.path().join("b.mkv"));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        // Film `a` plays as a stream for a while and is left with part of it stored.
        assert_eq!(cache.prepare(&a, 5, &|_| {}).unwrap(), Prepared::Stream);
        wait_until("something is stored", || stored(&cache, &a, 5) > 0);
        let a_store = cache.store_for(&a, 5).unwrap();
        // While it plays, a decode of another film does not prune it, far over the size as it is.
        cache.prepare(&b, 2, &|_| {}).unwrap();
        assert!(a_store.is_file() && fs::metadata(&a_store).unwrap().len() > 1000);
        cache.cancel(&a);
        // The part-stored track is in the cache's extensions (what Settings counts and clears).
        assert!(EXTS.contains(&a_store.extension().unwrap().to_str().unwrap()));
        // Left, it is the least recently played and goes when the next decode ends.
        let f = fs::File::options().write(true).open(&a_store).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        drop(f);
        cache.prepare(&b, 3, &|_| {}).unwrap();
        assert!(!a_store.exists());
        // A stream that completes brings the cache within its size itself, sparing its own store.
        let quick = Arc::new(FakeSource::new(STEREO, TRACK));
        let cache = SoundCache::with_encoder(sound.clone(), Box::new(Fake { calls: Arc::new(AtomicUsize::new(0)), slow: false }))
            .with_pcm_source(quick)
            .with_max_bytes(1000);
        let old = sound.join("old-s1v2.flac");
        fs::write(&old, vec![0u8; 5000]).unwrap();
        assert_eq!(cache.prepare(&a, 6, &|_| {}).unwrap(), Prepared::Stream);
        let session = cache.session_for(&a, 6).unwrap().unwrap();
        wait_until("the track is stored", || session.store().is_some_and(|s| s.is_complete()));
        wait_until("the cache is pruned", || !old.exists());
        assert!(cache.store_for(&a, 6).unwrap().is_file());
        cache.cancel(&a);
    }

    #[test]
    fn prune_keeps_recent_sidecars_and_drops_partials() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SoundCache::new(dir.path().to_path_buf());
        let old = dir.path().join("old-s1.flac");
        let new = dir.path().join("new-s2.webm");
        let part = dir.path().join("x-s3.1-0.part.webm");
        let other = dir.path().join("keep.txt");
        for p in [&old, &new, &part, &other] {
            fs::write(p, vec![0u8; 1000]).unwrap();
        }
        let f = fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        drop(f);
        cache.prune(1500);
        assert!(!old.exists() && !part.exists() && new.exists() && other.exists());
    }
}
