//! Thumbnail disk cache (encrypted, see `sealed`), prioritized worker queue and event batching.
//! No Tauri dependency.

use crate::cloud;
use crate::disk::{self, Urgency};
use crate::decode::{decode_thumbnail, encode_jpeg};
use crate::error::MediaError;
use crate::scan::{classify, MediaKind};
use crate::sealed;
use crate::shell_thumb::{cached_shell_thumbnail, shell_thumbnail};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use xxhash_rust::xxh3::xxh3_64;

/// Sharp up to the largest grid size at 100 % scaling; 4000 px photos still decode at 1/8.
const THUMB_EDGE: u32 = 480;
/// Long edge of the sharp thumbnails of large image tiles on high-DPI screens: made only when a
/// tile on screen asks for one (never in the background), kept in the same cache.
pub const LARGE_EDGE: u32 = 1024;
/// Sharp thumbnails made at the same time (each is a decode; the grid's own queue keeps going).
const LARGE_AT_ONCE: u32 = 2;
const JPEG_QUALITY: u8 = 85;
const BG: [u8; 3] = [0x0e, 0x0e, 0x0f];

/// Squares of the checkerboard shown behind transparent images, and their two greys: mid tones,
/// so both black and white artwork stays visible.
const CHECKER_SIZE: u32 = 8;
const CHECKER: [[u8; 3]; 2] = [[0x9a, 0x9a, 0x9a], [0xb8, 0xb8, 0xb8]];

/// Bump when thumbnails are rendered differently, so old cache files are not reused. The grid's
/// thumbnail URLs carry it too (`src/lib/mediaUrl.ts`), so the webview's own cache follows.
pub const RENDER_VERSION: u32 = 5;

/// "No pictures in this folder" markers older than this are removed by `prune`.
const NEGATIVE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// 16 hex chars: xxh3 of "{path_lowercase}|{size}|{modified_ms}|v{RENDER_VERSION}".
pub fn cache_key(path: &Path, size: u64, modified_ms: i64) -> String {
    let s = format!("{}|{}|{}|v{RENDER_VERSION}", path.to_string_lossy().to_lowercase(), size, modified_ms);
    format!("{:016x}", xxh3_64(s.as_bytes()))
}

/// Cache key of the `LARGE_EDGE` thumbnail of a file version.
pub fn large_key(path: &Path, size: u64, modified_ms: i64) -> String {
    let s = format!("{}|{}|{}|v{RENDER_VERSION}|e{LARGE_EDGE}", path.to_string_lossy().to_lowercase(), size, modified_ms);
    format!("{:016x}", xxh3_64(s.as_bytes()))
}

/// Admits `LARGE_AT_ONCE` sharp-thumbnail renders at a time.
struct LargeGate {
    busy: Mutex<u32>,
    freed: Condvar,
}

static LARGE_GATE: LargeGate = LargeGate { busy: Mutex::new(0), freed: Condvar::new() };

/// A place in the gate, given back when dropped.
struct LargeSlot;

fn enter_large_gate() -> LargeSlot {
    let mut busy = lock(&LARGE_GATE.busy);
    while *busy >= LARGE_AT_ONCE {
        busy = LARGE_GATE.freed.wait(busy).unwrap_or_else(|e| e.into_inner());
    }
    *busy += 1;
    LargeSlot
}

impl Drop for LargeSlot {
    fn drop(&mut self) {
        *lock(&LARGE_GATE.busy) -= 1;
        LARGE_GATE.freed.notify_one();
    }
}

/// Index entry of a "this folder has no pictures" marker for the folder key `key`.
fn negative_key(key: &str) -> String {
    format!("{key}.none")
}

/// Locks, recovering the data if another thread panicked while holding it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn stat_key(path: &Path) -> Result<String, MediaError> {
    let md = fs::metadata(path)?;
    Ok(cache_key(path, md.len(), crate::scan::modified_ms(&md)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// On screen in a view's grid; `set_visible` replaces this tier of that view.
    Visible,
    /// Asked for by something in front of the grid (the editor's filmstrip, the duplicates
    /// dialog). Goes after the grids' on-screen work but is never demoted by `set_visible`.
    Requested,
    Background,
}

#[derive(Debug, Clone)]
pub enum ThumbEvent {
    Ready { path: String },
    Failed { path: String, error: MediaError },
}

enum Store {
    /// Encrypted files in this folder.
    Disk(PathBuf, sealed::Key),
    Memory(Mutex<HashMap<String, Vec<u8>>>),
}

/// Keys of the files in the disk cache (`<key>` for thumbnails, `<key>.none` for "no pictures"
/// markers). Until `loaded` (the startup `prune` lists the folder once), a miss falls back to
/// checking the file itself; afterwards a lookup is a hash probe with no system call.
#[derive(Default)]
struct KeyIndex {
    keys: HashSet<String>,
    loaded: bool,
}

pub struct ThumbCache {
    store: Store,
    index: Mutex<KeyIndex>,
    /// Keys whose access time was already refreshed this session (one disk write per key, not
    /// one per display).
    touched: Mutex<HashSet<String>>,
}

impl ThumbCache {
    /// Falls back to memory-only if `dir` cannot be created or has no key to encrypt with: a
    /// picture is never written readable.
    pub fn new(dir: PathBuf) -> ThumbCache {
        let store = match fs::create_dir_all(&dir).and_then(|()| sealed::Key::of_folder(&dir)) {
            Ok(key) => Store::Disk(dir, key),
            Err(e) => {
                eprintln!(
                    "lumen: thumbnail cache dir {} unavailable ({e}); using memory-only cache",
                    dir.display()
                );
                Store::Memory(Mutex::new(HashMap::new()))
            }
        };
        ThumbCache { store, index: Mutex::new(KeyIndex::default()), touched: Mutex::new(HashSet::new()) }
    }

    /// A memory-only cache (tests).
    #[cfg(test)]
    fn memory() -> ThumbCache {
        ThumbCache { store: Store::Memory(Mutex::new(HashMap::new())), index: Mutex::new(KeyIndex::default()), touched: Mutex::new(HashSet::new()) }
    }

    pub fn is_memory_only(&self) -> bool {
        matches!(self.store, Store::Memory(_))
    }

    fn file_for(dir: &Path, key: &str) -> PathBuf {
        dir.join(format!("{key}.{}", sealed::EXT))
    }

    /// Whether the index entry `entry` (a key, or a negative marker key) exists.
    fn has_entry(&self, entry: &str, file: impl FnOnce(&Path) -> PathBuf) -> bool {
        match &self.store {
            Store::Disk(dir, _) => {
                {
                    let idx = lock(&self.index);
                    if idx.keys.contains(entry) {
                        return true;
                    }
                    if idx.loaded {
                        return false;
                    }
                }
                let found = file(dir).is_file();
                if found {
                    lock(&self.index).keys.insert(entry.to_string());
                }
                found
            }
            Store::Memory(m) => lock(m).contains_key(entry),
        }
    }

    /// True if a thumbnail with this cache key is stored.
    pub fn has_key(&self, key: &str) -> bool {
        self.has_entry(key, |dir| Self::file_for(dir, key))
    }

    /// True if a thumbnail for this version of the file (size and modified time) is stored.
    pub fn has_version(&self, path: &Path, size: u64, modified_ms: i64) -> bool {
        self.has_key(&cache_key(path, size, modified_ms))
    }

    /// True if a thumbnail for the file's current size and mtime is cached.
    pub fn contains(&self, path: &Path) -> bool {
        stat_key(path).map(|k| self.has_key(&k)).unwrap_or(false)
    }

    fn has_negative(&self, key: &str) -> bool {
        let entry = negative_key(key);
        self.has_entry(&entry, |dir| dir.join(&entry))
    }

    /// Cached JPEG bytes for the file as it is now; marks the entry as recently accessed.
    pub fn get(&self, path: &Path) -> Option<Vec<u8>> {
        self.get_key(&stat_key(path).ok()?)
    }

    /// Cached JPEG bytes for the file version `size` / `modified_ms` (no stat of the source).
    pub fn get_version(&self, path: &Path, size: u64, modified_ms: i64) -> Option<Vec<u8>> {
        self.get_key(&cache_key(path, size, modified_ms))
    }

    pub(crate) fn get_key(&self, key: &str) -> Option<Vec<u8>> {
        match &self.store {
            Store::Disk(dir, secret) => {
                if !self.has_key(key) {
                    return None;
                }
                let f = Self::file_for(dir, key);
                let bytes = match fs::read(&f).and_then(|b| secret.open(&b)) {
                    Ok(b) => b,
                    Err(e) => {
                        // Deleted behind our back (by hand, or by another Lumen's prune), or damaged.
                        eprintln!("lumen: cached thumbnail {} unreadable: {e}", f.display());
                        lock(&self.index).keys.remove(key);
                        return None;
                    }
                };
                // Touch mtime once per session as the access time used by prune. Failure only
                // affects eviction order, so it is logged and ignored.
                if lock(&self.touched).insert(key.to_string()) {
                    if let Err(e) = fs::OpenOptions::new().write(true).open(&f).and_then(|h| h.set_modified(SystemTime::now())) {
                        eprintln!("lumen: could not touch thumbnail {}: {e}", f.display());
                    }
                }
                Some(bytes)
            }
            Store::Memory(m) => lock(m).get(key).cloned(),
        }
    }

    fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), MediaError> {
        let dest = dir.join(name);
        let tmp = dir.join(format!("{name}.{:?}.tmp", std::thread::current().id()));
        fs::write(&tmp, bytes)?;
        if let Err(e) = fs::rename(&tmp, &dest) {
            if let Err(e2) = fs::remove_file(&tmp) {
                eprintln!("lumen: could not remove {}: {e2}", tmp.display());
            }
            return Err(e.into());
        }
        Ok(())
    }

    pub(crate) fn put(&self, key: &str, bytes: Vec<u8>) -> Result<(), MediaError> {
        match &self.store {
            Store::Disk(dir, secret) => {
                Self::write_atomic(dir, &format!("{key}.{}", sealed::EXT), &secret.seal(&bytes)?)?;
                lock(&self.index).keys.insert(key.to_string());
                lock(&self.touched).insert(key.to_string());
                Ok(())
            }
            Store::Memory(m) => {
                lock(m).insert(key.to_string(), bytes);
                Ok(())
            }
        }
    }

    /// The file at `old` is now at `new` (renamed or moved by Lumen: same contents and modified
    /// time). Its thumbnails (with the sharp one for large tiles) move to the new path's keys
    /// instead of being made again. False when there was none for this version (nothing to carry).
    pub fn carry(&self, old: &Path, new: &Path) -> Result<bool, MediaError> {
        let md = fs::metadata(new)?;
        self.transfer(old, new, &md, false)
    }

    /// Moves (or copies, with `keep`) the cached thumbnails of `old` to `new`, whose metadata is
    /// `md`: the grid's and the sharp one. False when there was no grid thumbnail.
    fn transfer(&self, old: &Path, new: &Path, md: &fs::Metadata, keep: bool) -> Result<bool, MediaError> {
        let (size, modified) = (md.len(), crate::scan::modified_ms(md));
        self.move_key(&large_key(old, size, modified), &large_key(new, size, modified), keep)?;
        self.move_key(&cache_key(old, size, modified), &cache_key(new, size, modified), keep)
    }

    /// Moves (or copies, with `keep`) a cached thumbnail from key `from` to `to`; false when there
    /// was none.
    fn move_key(&self, from: &str, to: &str, keep: bool) -> Result<bool, MediaError> {
        if from == to || !self.has_key(from) {
            return Ok(false);
        }
        let (from, to) = (from.to_string(), to.to_string());
        match &self.store {
            Store::Disk(dir, _) => {
                let (a, b) = (Self::file_for(dir, &from), Self::file_for(dir, &to));
                if keep {
                    fs::copy(&a, &b)?;
                } else {
                    fs::rename(&a, &b)?;
                }
                let mut idx = lock(&self.index);
                if !keep {
                    idx.keys.remove(&from);
                }
                idx.keys.insert(to.clone());
                drop(idx);
                lock(&self.touched).insert(to);
            }
            Store::Memory(m) => {
                let mut m = lock(m);
                let bytes = if keep { m.get(&from).cloned() } else { m.remove(&from) };
                if let Some(bytes) = bytes {
                    m.insert(to, bytes);
                }
            }
        }
        Ok(true)
    }

    /// The sharp (`LARGE_EDGE`) thumbnail of an image's version `size` / `modified_ms`, made now
    /// when it is not cached. NotFound when the file on disk is no longer that version (the grid
    /// asks again with the new one); Unsupported for anything but images.
    pub fn large(&self, path: &Path, size: u64, modified_ms: i64) -> Result<Vec<u8>, MediaError> {
        let key = large_key(path, size, modified_ms);
        if let Some(bytes) = self.get_key(&key) {
            return Ok(bytes);
        }
        if !matches!(classify(path), Some((MediaKind::Image, _))) {
            return Err(MediaError::Unsupported("sharp thumbnails are made for images only".into()));
        }
        let _slot = enter_large_gate();
        // Another request may have made it while this one waited.
        if let Some(bytes) = self.get_key(&key) {
            return Ok(bytes);
        }
        let md = fs::metadata(path)?;
        if md.len() != size || crate::scan::modified_ms(&md) != modified_ms {
            return Err(MediaError::NotFound(format!("{} changed", path.display())));
        }
        if cloud::online_only(&md) {
            return Err(not_downloaded(path));
        }
        let bytes = render_jpeg(path, LARGE_EDGE, Urgency::OnScreen)?;
        self.put(&key, bytes.clone())?;
        Ok(bytes)
    }

    /// Remembers that the folder version `key` has no pictures, so it is not listed again.
    fn put_negative(&self, key: &str) -> Result<(), MediaError> {
        let entry = negative_key(key);
        match &self.store {
            Store::Disk(dir, _) => {
                Self::write_atomic(dir, &entry, &[])?;
                lock(&self.index).keys.insert(entry);
                Ok(())
            }
            Store::Memory(m) => {
                lock(m).insert(entry, Vec::new());
                Ok(())
            }
        }
    }

    /// The file at `old` now lives at `new` (renamed or moved by Lumen; size and modified time
    /// unchanged): its thumbnail follows instead of being made again. With `keep`, the old entry
    /// stays too (a copy). Nothing happens when no thumbnail was cached.
    pub fn moved(&self, old: &Path, new: &Path, keep: bool) {
        let Ok(md) = fs::metadata(new) else { return };
        if !md.is_file() {
            return;
        }
        self.follow_one(old, new, &md, keep);
    }

    /// The folder at `old` now lives at `new` (renamed, moved or, with `keep`, copied by Lumen):
    /// its picture and the thumbnails of everything in it follow, as [`ThumbCache::moved`] does for
    /// one file. One
    /// walk of `new` (sizes and times come with the listing) and one rename per file; links are not
    /// followed.
    pub fn moved_tree(&self, old: &Path, new: &Path, keep: bool) {
        // The folder's own picture (its mosaic) too.
        if let Ok(md) = fs::metadata(new) {
            self.follow_one(old, new, &md, keep);
        }
        let mut stack = vec![(old.to_path_buf(), new.to_path_buf())];
        while let Some((old_dir, new_dir)) = stack.pop() {
            let entries = match fs::read_dir(&new_dir) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("lumen: thumbnails could not follow the folder {}: {e}", new_dir.display());
                    continue;
                }
            };
            for entry in entries.flatten() {
                let Ok(md) = entry.metadata() else { continue };
                let (from, to) = (old_dir.join(entry.file_name()), new_dir.join(entry.file_name()));
                if md.file_type().is_symlink() {
                    continue;
                }
                self.follow_one(&from, &to, &md, keep);
                if md.is_dir() {
                    stack.push((from, to));
                }
            }
        }
    }

    /// Moves (or copies, with `keep`) the cached thumbnails of `old` to `new`, whose metadata is
    /// `md`. A failure only costs a new thumbnail, so it is logged.
    fn follow_one(&self, old: &Path, new: &Path, md: &fs::Metadata, keep: bool) {
        if let Err(e) = self.transfer(old, new, md, keep) {
            eprintln!("lumen: the thumbnail of {} could not follow it to {}: {e}", old.display(), new.display());
        }
    }

    /// Stores a thumbnail for `path` as it is now (tests of other modules).
    #[cfg(test)]
    pub(crate) fn insert_for_test(&self, path: &Path, bytes: Vec<u8>) {
        self.put(&stat_key(path).unwrap(), bytes).unwrap();
    }

    /// Deletes least recently accessed thumbnails until the total is at most `max_bytes`, drops
    /// old "no pictures" markers, and loads the key index from what is left. Pictures an older
    /// Lumen left readable are encrypted first. No-op in memory-only mode.
    pub fn prune(&self, max_bytes: u64) {
        let Store::Disk(dir, secret) = &self.store else { return };
        seal_readable(dir, secret);
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) => {
                eprintln!("lumen: could not list thumbnail cache {}: {e}", dir.display());
                return;
            }
        };
        let now = SystemTime::now();
        let mut files: Vec<(SystemTime, u64, PathBuf, String)> = Vec::new();
        let mut negatives: Vec<String> = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(md) = entry.metadata() else { continue };
            let modified = md.modified().unwrap_or(UNIX_EPOCH);
            if let Some(key) = name.strip_suffix(sealed::EXT).and_then(|n| n.strip_suffix('.')) {
                files.push((modified, md.len(), entry.path(), key.to_string()));
            } else if name.ends_with(".none") {
                if now.duration_since(modified).unwrap_or_default() > NEGATIVE_MAX_AGE {
                    if let Err(e) = fs::remove_file(entry.path()) {
                        eprintln!("lumen: could not prune {}: {e}", entry.path().display());
                    }
                } else {
                    negatives.push(name);
                }
            }
        }
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        files.sort_by_key(|f| f.0);
        let mut kept: Vec<String> = Vec::with_capacity(files.len());
        for (_, len, path, key) in files {
            if total > max_bytes {
                match fs::remove_file(&path) {
                    Ok(()) => {
                        total -= len;
                        lock(&self.index).keys.remove(&key);
                        continue;
                    }
                    Err(e) => eprintln!("lumen: could not prune {}: {e}", path.display()),
                }
            }
            kept.push(key);
        }
        let mut idx = lock(&self.index);
        idx.keys.extend(kept);
        idx.keys.extend(negatives);
        idx.loaded = true;
    }
}

/// Replaces the readable pictures (`<key>.jpg`) an older Lumen kept in `dir` with encrypted ones
/// that keep their access time, and removes what its interrupted writes left. A picture that can't
/// be encrypted is removed all the same: it only has to be made again.
fn seal_readable(dir: &Path, secret: &sealed::Key) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut gone = 0;
    for entry in rd.flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if let Some(key) = name.strip_suffix(".jpg") {
            let dest = ThumbCache::file_for(dir, key);
            if !dest.exists() {
                let sealed = || -> Result<(), MediaError> {
                    let used = entry.metadata()?.modified()?;
                    ThumbCache::write_atomic(dir, &format!("{key}.{}", sealed::EXT), &secret.seal(&fs::read(&path)?)?)?;
                    fs::OpenOptions::new().write(true).open(&dest)?.set_modified(used)?;
                    Ok(())
                };
                if let Err(e) = sealed() {
                    eprintln!("lumen: could not encrypt {}: {e}", path.display());
                }
            }
        } else if !(name.contains(".jpg.") && name.ends_with(".tmp")) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => gone += 1,
            Err(e) => eprintln!("lumen: could not remove the readable picture {}: {e}", path.display()),
        }
    }
    if gone > 0 {
        eprintln!("lumen: {gone} readable picture(s) in {} are encrypted now", dir.display());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Visible,
    Background,
}

/// A folder as the queue compares it: `\` separators, no trailing one, lower case.
fn folder_key(folder: &Path) -> String {
    folder.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether `path` lies in the folder `key` (a `folder_key`) or below it.
fn is_under(path: &Path, key: &str) -> bool {
    let p = folder_key(path);
    p.len() > key.len() && p.starts_with(key) && p.as_bytes()[key.len()] == b'\\'
}

/// The waiting work of one open folder view (a pane on screen). A path's live tier is in `tiers`;
/// the deques may hold stale copies (a promoted or dropped path), which workers skip when they pop
/// them. That keeps promotion O(1).
struct ViewWork {
    id: String,
    /// The folder the view shows (a `folder_key`).
    folder: String,
    visible: VecDeque<PathBuf>,
    background: VecDeque<PathBuf>,
    tiers: HashMap<PathBuf, Tier>,
    /// Set by every `open_view`; `enqueue_uncached` drops work of an older listing.
    generation: u64,
}

impl ViewWork {
    /// Next waiting path of `tier`, skipping stale deque entries.
    fn pop(&mut self, tier: Tier) -> Option<PathBuf> {
        let deque = match tier {
            Tier::Visible => &mut self.visible,
            Tier::Background => &mut self.background,
        };
        while let Some(p) = deque.pop_front() {
            if self.tiers.get(&p) == Some(&tier) {
                self.tiers.remove(&p);
                return Some(p);
            }
        }
        None
    }

    /// Paths of the visible tier that are still waiting, in order.
    fn waiting_visible(&self) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        self.visible
            .iter()
            .filter(|p| self.tiers.get(*p) == Some(&Tier::Visible) && seen.insert((*p).clone()))
            .cloned()
            .collect()
    }
}

/// Waiting work of every open view. Each view (a folder pane on screen) has its own visible and
/// background tier, so a second pane or another tab never replaces or drops the first one's work;
/// closing a view drops exactly its own. Requested work (the editor's filmstrip, the duplicates
/// dialog) belongs to no view: it lives as long as some open view shows the folder it is in.
#[derive(Default)]
struct State {
    /// The view in front (the active pane) first: within a tier its work is taken first.
    views: Vec<ViewWork>,
    requested: VecDeque<PathBuf>,
    /// The requested paths still waiting (`requested` may hold stale copies).
    requested_live: HashSet<PathBuf>,
    in_flight: HashSet<PathBuf>,
    /// The last generation handed out by `open_view`.
    generations: u64,
    shutdown: bool,
}

impl State {
    fn view(&mut self, id: &str) -> Option<&mut ViewWork> {
        self.views.iter_mut().find(|v| v.id == id)
    }

    fn push_visible(&mut self, view: &str, p: PathBuf) {
        // A requested path keeps its tier: the grid's set_visible must not demote it later.
        if self.in_flight.contains(&p) || self.requested_live.contains(&p) {
            return;
        }
        let Some(v) = self.view(view) else { return };
        v.tiers.insert(p.clone(), Tier::Visible);
        v.visible.push_back(p);
    }

    fn push_requested(&mut self, p: PathBuf) {
        if self.in_flight.contains(&p) || self.requested_live.contains(&p) {
            return;
        }
        // Promoted: the copies waiting in the views' own tiers become stale.
        for v in &mut self.views {
            v.tiers.remove(&p);
        }
        self.requested_live.insert(p.clone());
        self.requested.push_back(p);
    }

    fn push_background(&mut self, view: &str, p: PathBuf) {
        if self.in_flight.contains(&p) || self.requested_live.contains(&p) {
            return;
        }
        let Some(v) = self.view(view) else { return };
        if v.tiers.contains_key(&p) {
            return;
        }
        v.tiers.insert(p.clone(), Tier::Background);
        v.background.push_back(p);
    }

    /// Next path to work on: what is on screen (the front view first), then requested work, then
    /// the background (the front view first). Stale deque entries are skipped. A path waiting in
    /// two views (the same folder in both panes) is taken for both at once.
    fn take(&mut self) -> Option<(PathBuf, Urgency)> {
        let (taken, urgency) = match self.pop_views(Tier::Visible).or_else(|| self.pop_requested()) {
            Some(p) => (p, Urgency::OnScreen),
            None => (self.pop_views(Tier::Background)?, Urgency::Background),
        };
        for v in &mut self.views {
            v.tiers.remove(&taken);
        }
        Some((taken, urgency))
    }

    #[cfg(test)]
    fn pop(&mut self) -> Option<PathBuf> {
        self.take().map(|(p, _)| p)
    }

    fn pop_views(&mut self, tier: Tier) -> Option<PathBuf> {
        self.views.iter_mut().find_map(|v| v.pop(tier))
    }

    fn pop_requested(&mut self) -> Option<PathBuf> {
        while let Some(p) = self.requested.pop_front() {
            if self.requested_live.remove(&p) {
                return Some(p);
            }
        }
        None
    }

    /// Makes `paths` the whole visible tier of `view`; its waiting visible paths not among them
    /// become its background. Requested paths and other views are left alone.
    fn replace_visible(&mut self, view: &str, paths: Vec<PathBuf>) {
        let Some(v) = self.view(view) else { return };
        let wanted: HashSet<&PathBuf> = paths.iter().collect();
        for p in v.waiting_visible() {
            if !wanted.contains(&p) {
                v.tiers.insert(p.clone(), Tier::Background);
                v.background.push_back(p);
            }
        }
        v.visible.clear();
        for p in paths {
            self.push_visible(view, p);
        }
    }

    /// Drops requested work that no open view's folder holds any more.
    fn prune_requested(&mut self) {
        let views = &self.views;
        self.requested_live.retain(|p| views.iter().any(|v| is_under(p, &v.folder)));
        let live = &self.requested_live;
        self.requested.retain(|p| live.contains(p));
    }

    /// `view` shows `folder` from now on (see `ThumbQueue::open_view`).
    fn open_view(&mut self, view: &str, folder: &Path) -> u64 {
        let key = folder_key(folder);
        self.generations += 1;
        let generation = self.generations;
        match self.view(view) {
            Some(v) => {
                let same = v.folder == key;
                v.visible.clear();
                v.background.clear();
                v.tiers.clear();
                v.generation = generation;
                v.folder = key;
                if !same {
                    self.prune_requested();
                }
            }
            None => self.views.push(ViewWork {
                id: view.to_string(),
                folder: key,
                visible: VecDeque::new(),
                background: VecDeque::new(),
                tiers: HashMap::new(),
                generation,
            }),
        }
        generation
    }

    fn close_view(&mut self, view: &str) {
        self.views.retain(|v| v.id != view);
        self.prune_requested();
    }

    fn focus_view(&mut self, view: &str) {
        if let Some(at) = self.views.iter().position(|v| v.id == view) {
            let v = self.views.remove(at);
            self.views.insert(0, v);
        }
    }

    fn waiting(&self) -> usize {
        self.views.iter().map(|v| v.tiers.len()).sum::<usize>() + self.requested_live.len()
    }
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
}

pub struct ThumbQueue {
    cache: Arc<ThumbCache>,
    on_event: Arc<dyn Fn(ThumbEvent) + Send + Sync>,
    shared: Arc<Shared>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl ThumbQueue {
    pub fn new(
        cache: Arc<ThumbCache>,
        workers: usize,
        on_event: impl Fn(ThumbEvent) + Send + Sync + 'static,
    ) -> ThumbQueue {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), cv: Condvar::new() });
        let on_event: Arc<dyn Fn(ThumbEvent) + Send + Sync> = Arc::new(on_event);
        let handles = (0..workers.max(1))
            .map(|_| {
                let shared = shared.clone();
                let cache = cache.clone();
                let on_event = on_event.clone();
                std::thread::spawn(move || worker_loop(&shared, &cache, &*on_event))
            })
            .collect();
        ThumbQueue { cache, on_event, shared, workers: handles }
    }

    /// Splits off the paths that are already cached and reports them `Ready` at once.
    fn report_cached(&self, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        // Stat outside the lock.
        let (cached, todo): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| self.cache.contains(p));
        for p in cached {
            (self.on_event)(ThumbEvent::Ready { path: p.to_string_lossy().to_string() });
        }
        todo
    }

    /// Cached paths get an immediate `Ready` event; paths already queued are skipped. `Visible`
    /// and `Background` work joins the tiers of `view` (dropped when that view is not open): a
    /// `Visible` request for a path queued as background promotes it, and visible requests go
    /// ahead of all background work (in the order given, after earlier visible requests).
    /// `Requested` work belongs to no view (`view` is not looked at).
    pub fn enqueue(&self, view: &str, paths: Vec<PathBuf>, priority: Priority) {
        let todo = self.report_cached(paths);
        if todo.is_empty() {
            return;
        }
        let mut st = lock(&self.shared.state);
        for p in todo {
            match priority {
                Priority::Visible => st.push_visible(view, p),
                Priority::Requested => st.push_requested(p),
                Priority::Background => st.push_background(view, p),
            }
        }
        drop(st);
        self.shared.cv.notify_all();
    }

    /// Background work of `view` for paths the caller already knows are not cached (no stat, no
    /// events), for the listing whose `open_view` returned `generation`. Dropped when the view was
    /// opened again or closed since, so a slow setup of a folder the user has left never queues
    /// its work.
    pub fn enqueue_uncached(&self, view: &str, paths: Vec<PathBuf>, generation: u64) {
        if paths.is_empty() {
            return;
        }
        let mut st = lock(&self.shared.state);
        if st.view(view).map(|v| v.generation) != Some(generation) {
            return;
        }
        for p in paths {
            st.push_background(view, p);
        }
        drop(st);
        self.shared.cv.notify_all();
    }

    /// Replaces the visible tier of `view` with `paths` (what is on screen there now, in order).
    /// Its visible work that is no longer on screen falls back to its background tier, so it is
    /// not lost. Other views keep their tiers. Nothing happens for a view that is not open.
    pub fn set_visible(&self, view: &str, paths: Vec<PathBuf>) {
        if !lock(&self.shared.state).views.iter().any(|v| v.id == view) {
            return;
        }
        let todo = self.report_cached(paths);
        lock(&self.shared.state).replace_visible(view, todo);
        self.shared.cv.notify_all();
    }

    /// `view` shows `folder` from now on; returns the generation for that listing's
    /// `enqueue_uncached`. The view's waiting visible and background work is dropped (work in
    /// flight finishes): the grid and the folder's setup send it again. Listing the folder the
    /// view already shows (F5, a watcher rescan, a new subfolder) keeps requested work, which the
    /// filmstrip and the duplicates dialog ask for only once; another folder drops the requested
    /// work no open view holds any more. Other views are never touched.
    pub fn open_view(&self, view: &str, folder: &Path) -> u64 {
        lock(&self.shared.state).open_view(view, folder)
    }

    /// `view` is gone (its tab was closed or left the screen): its waiting work is dropped, and
    /// requested work only its folder held.
    pub fn close_view(&self, view: &str) {
        lock(&self.shared.state).close_view(view);
    }

    /// `view` is the one the user works in: its work is taken first within each tier.
    pub fn focus_view(&self, view: &str) {
        lock(&self.shared.state).focus_view(view);
    }

    /// Number of paths waiting (not in flight).
    pub fn waiting(&self) -> usize {
        lock(&self.shared.state).waiting()
    }

    /// A queue without workers, so its work stays waiting for a test to inspect.
    #[cfg(test)]
    pub(crate) fn idle(cache: Arc<ThumbCache>) -> ThumbQueue {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), cv: Condvar::new() });
        ThumbQueue { cache, on_event: Arc::new(|_| {}), shared, workers: Vec::new() }
    }

    /// Takes the next waiting path in work order (tests only, with an `idle` queue).
    #[cfg(test)]
    pub(crate) fn pop_waiting(&self) -> Option<PathBuf> {
        lock(&self.shared.state).pop()
    }
}

impl Drop for ThumbQueue {
    fn drop(&mut self) {
        lock(&self.shared.state).shutdown = true;
        self.shared.cv.notify_all();
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
    }
}

fn worker_loop(shared: &Shared, cache: &ThumbCache, on_event: &(dyn Fn(ThumbEvent) + Send + Sync)) {
    loop {
        let (path, urgency) = {
            let mut st = lock(&shared.state);
            loop {
                if st.shutdown {
                    return;
                }
                if let Some((p, urgency)) = st.take() {
                    st.in_flight.insert(p.clone());
                    break (p, urgency);
                }
                st = shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let result = catch_unwind(AssertUnwindSafe(|| process(cache, &path, urgency)))
            .unwrap_or_else(|_| Err(MediaError::Decode("thumbnail worker panicked".into())));
        lock(&shared.state).in_flight.remove(&path);
        let path_s = path.to_string_lossy().to_string();
        match result {
            Ok(()) => on_event(ThumbEvent::Ready { path: path_s }),
            Err(error) => on_event(ThumbEvent::Failed { path: path_s, error }),
        }
    }
}

/// A file's thumbnail picture: Windows' own for video (a tone-mapped frame for HDR video), the cover (else Windows') for sound, a decode for images. Camera raw
/// files use the picture the camera embedded (Windows' thumbnail, fast) and are decoded in full
/// only when there is none.
fn render_file(path: &Path, urgency: Urgency) -> Result<image::RgbaImage, MediaError> {
    render_file_at(path, THUMB_EDGE, urgency).map(|(img, _)| img)
}

/// The frame a tenth into a video Windows has no thumbnail for (FLV, VOB, MXF, ...). `None` without
/// FFmpeg or when it can't read a frame either.
fn ffmpeg_thumbnail(path: &Path, edge: u32) -> Option<image::RgbaImage> {
    crate::ffmpeg::tools()?;
    let probe = crate::ffmpeg::probe(path).ok()?;
    let video = probe.video.as_ref()?;
    let (w, h) = (video.width.max(1) as u64, video.height.max(1) as u64);
    let width = (edge as u64 * w / w.max(h)).min(w).max(2) as u32;
    let jpeg = match crate::ffmpeg::key_frame_jpeg(path, probe.duration.unwrap_or(0.0) / 10.0, width, &|| false) {
        Ok(jpeg) => jpeg,
        Err(e) => {
            eprintln!("lumen: no frame of {} for its thumbnail ({e:?})", path.display());
            return None;
        }
    };
    image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).ok().map(|img| img.into_rgba8())
}

/// `render_file` with the long edge at most `edge`; true when Lumen decoded the picture itself
/// (not Windows' thumbnail).
fn render_file_at(path: &Path, edge: u32, urgency: Urgency) -> Result<(image::RgbaImage, bool), MediaError> {
    match classify(path) {
        // An HDR video gets a tone-mapped frame: Windows' thumbnail of one is too bright or too dark.
        Some((MediaKind::Video, _)) => match crate::video_info::hdr_thumbnail(path, edge) {
            Some(img) => Ok((img, false)),
            None => Ok((shell_thumbnail(path, edge).or_else(|e| ffmpeg_thumbnail(path, edge).ok_or(e))?, false)),
        },
        // Embedded or folder cover first (the shell has none for Opus, many WMAs, cover.jpg).
        Some((MediaKind::Audio, _)) => Ok((crate::audio::cover::cover_image(path, edge).or_else(|_| shell_thumbnail(path, edge))?, false)),
        Some((MediaKind::Image, ext)) if crate::scan::is_raw(&ext) => match shell_thumbnail(path, edge) {
            Ok(img) => Ok((img, false)),
            Err(e) => {
                eprintln!("lumen: no embedded thumbnail in {} ({e}); decoding it", path.display());
                Ok((on_checkerboard(decode_thumbnail(path, edge)?), true))
            }
        },
        _ => {
            disk::read_ahead(path, urgency);
            Ok((on_checkerboard(decode_thumbnail(path, edge)?), true))
        }
    }
}

/// The thumbnail JPEG of a file at `edge`. Wide-gamut photos Lumen decoded keep their profile, so
/// the grid shows them as the viewer does.
fn render_jpeg(path: &Path, edge: u32, urgency: Urgency) -> Result<Vec<u8>, MediaError> {
    let (img, decoded) = render_file_at(path, edge, urgency)?;
    let jpeg = encode_jpeg(&img, JPEG_QUALITY, BG);
    if !decoded {
        return Ok(jpeg);
    }
    Ok(match crate::icc::display_profile(path, 0) {
        Some(icc) => crate::icc::embed_in_jpeg(jpeg, &icc),
        None => jpeg,
    })
}

fn not_downloaded(path: &Path) -> MediaError {
    MediaError::OnlineOnly(format!("{} is only in the cloud", path.display()))
}

/// Smaller pictures than this in Windows' cache look worse than the plain icon: the thumbnail is
/// kept for good, also after the file is downloaded.
const ONLINE_MIN_EDGE: u32 = 256;

/// The picture of an online-only file, from what Windows has already: never a download.
fn online_picture(path: &Path) -> Option<image::RgbaImage> {
    // A cloud drive that offers none is normal, so that is not logged.
    let img = cached_shell_thumbnail(path, THUMB_EDGE).ok()?;
    (img.width().max(img.height()) >= ONLINE_MIN_EDGE).then(|| on_checkerboard(img))
}

fn process(cache: &ThumbCache, path: &Path, urgency: Urgency) -> Result<(), MediaError> {
    let md = fs::metadata(path)?;
    let key = cache_key(path, md.len(), crate::scan::modified_ms(&md));
    if cache.has_key(&key) {
        return Ok(());
    }
    if md.is_dir() {
        if cache.has_negative(&key) {
            return Err(MediaError::Unsupported("no pictures in this folder".into()));
        }
        if cloud::folder_online_only(&md) {
            return Err(not_downloaded(path));
        }
        // Only a folder with no photos or videos at all is remembered as such. Pictures that
        // failed to decode (a missing HEIF or Raw extension, offline placeholders, files locked
        // during an import) are tried again next time, since nothing about the folder changes
        // when the cause goes away.
        return match folder_mosaic(cache, path, urgency)? {
            Some(img) => cache.put(&key, encode_jpeg(&img, JPEG_QUALITY, BG)),
            None => {
                if let Err(w) = cache.put_negative(&key) {
                    eprintln!("lumen: could not remember that {} has no pictures: {w}", path.display());
                }
                Err(MediaError::Unsupported("no pictures in this folder".into()))
            }
        };
    }
    let jpeg = if cloud::online_only(&md) {
        encode_jpeg(&online_picture(path).ok_or_else(|| not_downloaded(path))?, JPEG_QUALITY, BG)
    } else {
        render_jpeg(path, THUMB_EDGE, urgency)?
    };
    cache.put(&key, jpeg)
}

/// Pictures in a folder mosaic: up to this many, the first by name.
const MOSAIC_CELLS: usize = 4;
/// Pixels between mosaic cells (the tile background shows through).
const MOSAIC_GAP: u32 = 4;

/// A photo or video inside a folder, from its directory entry (no extra system calls on Windows).
struct Member {
    name: String,
    path: PathBuf,
    size: u64,
    modified_ms: i64,
    /// Not downloaded: only a picture that exists already may stand for it.
    online: bool,
}

/// The photos and videos directly in `dir`, natural name order. Hidden items follow the grid's
/// rules; nothing else is opened or stat'ed.
fn mosaic_members(dir: &Path) -> Result<Vec<Member>, MediaError> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                eprintln!("lumen: mosaic: skipping unreadable entry in {}: {e}", dir.display());
                continue;
            }
        };
        let path = item.path();
        if !matches!(classify(&path), Some((MediaKind::Image | MediaKind::Video, _))) {
            continue;
        }
        let md = match crate::scan::dir_entry_metadata(&item) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("lumen: mosaic: skipping {}: {e}", path.display());
                continue;
            }
        };
        if !md.is_file() || crate::scan::is_left_out(&md) {
            continue;
        }
        out.push(Member {
            name: item.file_name().to_string_lossy().into_owned(),
            path,
            size: md.len(),
            modified_ms: crate::scan::modified_ms(&md),
            online: cloud::online_only(&md),
        });
    }
    out.sort_by(|a, b| crate::scan::natural_cmp(&a.name, &b.name));
    Ok(out)
}

/// The picture of one member: its cached thumbnail, else its full thumbnail made now and cached
/// (so entering the folder does not decode it again).
fn cell_picture(cache: &ThumbCache, m: &Member, urgency: Urgency) -> Option<image::RgbaImage> {
    let key = cache_key(&m.path, m.size, m.modified_ms);
    if let Some(bytes) = cache.get_key(&key) {
        match image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg) {
            Ok(img) => return Some(img.into_rgba8()),
            Err(e) => eprintln!("lumen: cached thumbnail of {} unreadable: {e}", m.path.display()),
        }
    }
    if m.online {
        return online_picture(&m.path);
    }
    let img = match render_file(&m.path, urgency) {
        Ok(img) => img,
        Err(e) => {
            eprintln!("lumen: no mosaic picture for {}: {e}", m.path.display());
            return None;
        }
    };
    if let Err(e) = cache.put(&key, encode_jpeg(&img, JPEG_QUALITY, BG)) {
        eprintln!("lumen: could not cache the thumbnail of {}: {e}", m.path.display());
    }
    Some(img)
}

/// Scales `img` to cover a `w` x `h` cell and crops the middle.
fn cover(img: &image::RgbaImage, w: u32, h: u32) -> image::RgbaImage {
    let (iw, ih) = img.dimensions();
    let scale = (w as f64 / iw.max(1) as f64).max(h as f64 / ih.max(1) as f64);
    let (sw, sh) = (((iw as f64 * scale).ceil() as u32).max(w), ((ih as f64 * scale).ceil() as u32).max(h));
    let scaled = image::imageops::resize(img, sw, sh, image::imageops::FilterType::Triangle);
    image::imageops::crop_imm(&scaled, (sw - w) / 2, (sh - h) / 2, w, h).to_image()
}

/// Cells (x, y, w, h) for `n` pictures on a square of `edge`: one fills it, two side by side, three
/// as one big and two small, four as a 2 x 2 grid.
pub(crate) fn mosaic_layout(n: usize, edge: u32) -> Vec<(u32, u32, u32, u32)> {
    let half = (edge - MOSAIC_GAP) / 2;
    let far = edge - half;
    match n {
        0 => vec![],
        1 => vec![(0, 0, edge, edge)],
        2 => vec![(0, 0, half, edge), (far, 0, half, edge)],
        3 => vec![(0, 0, half, edge), (far, 0, half, half), (far, far, half, half)],
        _ => vec![(0, 0, half, half), (far, 0, half, half), (0, far, half, half), (far, far, half, half)],
    }
}

/// A folder's preview: its first photos and videos (natural name order, as the grid sorts) in a
/// mosaic. `None` when the folder has no photos or videos, so its tile keeps the folder icon; an
/// error when it has some but none of them could be read (worth trying again later).
fn folder_mosaic(cache: &ThumbCache, dir: &Path, urgency: Urgency) -> Result<Option<image::RgbaImage>, MediaError> {
    let members = mosaic_members(dir)?;
    if members.is_empty() {
        return Ok(None);
    }
    // Downloaded ones first (a stable sort: name order within each), so a few files kept online do
    // not leave the folder without a preview.
    let mut order: Vec<&Member> = members.iter().collect();
    order.sort_by_key(|m| m.online);
    let pictures: Vec<image::RgbaImage> = order
        .into_iter()
        // A few spares, in case some can't be read.
        .take(MOSAIC_CELLS + 4)
        .filter_map(|m| cell_picture(cache, m, urgency))
        .take(MOSAIC_CELLS)
        .collect();
    if pictures.is_empty() && members.iter().any(|m| m.online) {
        return Err(not_downloaded(dir));
    }
    if pictures.is_empty() {
        return Err(MediaError::Decode("none of the pictures in this folder could be read".into()));
    }
    let edge = THUMB_EDGE;
    let mut out = image::RgbaImage::from_pixel(edge, edge, image::Rgba([BG[0], BG[1], BG[2], 255]));
    for (pic, (x, y, w, h)) in pictures.iter().zip(mosaic_layout(pictures.len(), edge)) {
        image::imageops::replace(&mut out, &cover(pic, w, h), x as i64, y as i64);
    }
    Ok(Some(out))
}

/// Puts an image that has transparent pixels on a grey checkerboard (opaque images are returned
/// as they are): dark artwork on a transparent background would vanish on the dark tile.
pub(crate) fn on_checkerboard(mut img: image::RgbaImage) -> image::RgbaImage {
    if img.pixels().all(|p| p[3] == 255) {
        return img;
    }
    for (x, y, p) in img.enumerate_pixels_mut() {
        let a = p[3] as u32;
        let bg = CHECKER[(((x / CHECKER_SIZE) + (y / CHECKER_SIZE)) % 2) as usize];
        for c in 0..3 {
            p[c] = ((p[c] as u32 * a + bg[c] as u32 * (255 - a) + 127) / 255) as u8;
        }
        p[3] = 255;
    }
    img
}

/// A failed thumbnail in a `ThumbBatch`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThumbFailure {
    pub path: String,
    pub error: MediaError,
}

/// Thumbnail events collected over one flush interval, sent to the UI as a single message.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ThumbBatch {
    pub ready: Vec<String>,
    pub failed: Vec<ThumbFailure>,
}

impl ThumbBatch {
    fn is_empty(&self) -> bool {
        self.ready.is_empty() && self.failed.is_empty()
    }

    fn push(&mut self, ev: ThumbEvent) {
        match ev {
            ThumbEvent::Ready { path } => self.ready.push(path),
            ThumbEvent::Failed { path, error } => self.failed.push(ThumbFailure { path, error }),
        }
    }
}

#[derive(Default)]
struct BatchState {
    pending: ThumbBatch,
    shutdown: bool,
}

/// Coalesces thumbnail events: the first event after a quiet spell is sent at once, then at most
/// one batch per `interval`. Each batch is one webview message, however many thumbnails it holds.
pub struct EventBatcher {
    shared: Arc<(Mutex<BatchState>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl EventBatcher {
    pub fn new(interval: Duration, sink: impl Fn(ThumbBatch) + Send + 'static) -> EventBatcher {
        let shared: Arc<(Mutex<BatchState>, Condvar)> = Arc::default();
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("thumb-events".into())
            .spawn(move || loop {
                let batch = {
                    let (m, cv) = &*worker;
                    let mut st = lock(m);
                    while st.pending.is_empty() && !st.shutdown {
                        st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
                    }
                    if st.pending.is_empty() {
                        return; // shut down with nothing left to send
                    }
                    std::mem::take(&mut st.pending)
                };
                sink(batch);
                std::thread::sleep(interval);
            })
            .map_err(|e| eprintln!("lumen: could not start the thumbnail event thread: {e}"))
            .ok();
        EventBatcher { shared, thread }
    }

    pub fn push(&self, ev: ThumbEvent) {
        let (m, cv) = &*self.shared;
        lock(m).pending.push(ev);
        cv.notify_one();
    }
}

impl Drop for EventBatcher {
    /// Sends what is pending, then stops.
    fn drop(&mut self) {
        let (m, cv) = &*self.shared;
        lock(m).shutdown = true;
        cv.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const T: Duration = Duration::from_secs(10);
    /// The one view most queue tests work in.
    const V: &str = "v";

    /// A state with the views `ids` open (in that order, the first in front), each on its own folder.
    fn state_with(ids: &[&str]) -> State {
        let mut st = State::default();
        for id in ids {
            st.open_view(id, Path::new(&format!("C:\\{id}")));
        }
        st
    }

    #[test]
    fn sharp_thumbnails_are_made_on_request_for_the_named_version() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(dir.path().join("cache"));
        let photo = dir.path().join("big.png");
        image::RgbImage::from_pixel(2000, 1000, image::Rgb([10, 200, 10])).save(&photo).unwrap();
        let md = fs::metadata(&photo).unwrap();
        let (size, modified) = (md.len(), crate::scan::modified_ms(&md));
        let bytes = cache.large(&photo, size, modified).unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (LARGE_EDGE, LARGE_EDGE / 2));
        // Kept apart from the normal thumbnail; asked again, the same bytes come from the cache.
        assert!(cache.has_key(&large_key(&photo, size, modified)));
        assert!(!cache.has_version(&photo, size, modified));
        assert_eq!(cache.large(&photo, size, modified).unwrap(), bytes);
        // A version the file no longer has is not made.
        assert!(matches!(cache.large(&photo, size + 1, modified), Err(MediaError::NotFound(_))));
        let song = dir.path().join("a.mp3");
        fs::write(&song, b"x").unwrap();
        assert!(matches!(cache.large(&song, 1, 0), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn a_renamed_file_keeps_its_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        for memory in [false, true] {
            let cache = if memory {
                ThumbCache::memory()
            } else {
                ThumbCache::new(dir.path().join("cache"))
            };
            let old = dir.path().join(format!("IMG_{memory}.png"));
            image::RgbImage::from_pixel(32, 24, image::Rgb([200, 10, 10])).save(&old).unwrap();
            process(&cache, &old, Urgency::Background).unwrap();
            let bytes = cache.get(&old).unwrap();
            let new = dir.path().join(format!("Trip {memory}.png"));
            let md = fs::metadata(&old).unwrap();
            let sharp = cache.large(&old, md.len(), crate::scan::modified_ms(&md)).unwrap();
            fs::rename(&old, &new).unwrap();
            assert!(cache.carry(&old, &new).unwrap());
            assert!(cache.has_key(&large_key(&new, md.len(), crate::scan::modified_ms(&md))));
            assert_eq!(cache.large(&new, md.len(), crate::scan::modified_ms(&md)).unwrap(), sharp);
            // Served from the cache under the new name, the same bytes (not made again).
            assert!(cache.contains(&new));
            assert_eq!(cache.get(&new).unwrap(), bytes);
            // Nothing left to carry for the old name.
            assert!(!cache.carry(&old, &new).unwrap());
        }
    }

    #[test]
    fn a_thumbnail_follows_a_rename_and_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        for cache in [ThumbCache::new(tmp.path().join("cache")), ThumbCache::memory()] {
            let (a, b, c) = (tmp.path().join("a.jpg"), tmp.path().join("b.jpg"), tmp.path().join("c.jpg"));
            fs::write(&a, b"photo").unwrap();
            cache.put(&stat_key(&a).unwrap(), b"thumb".to_vec()).unwrap();
            fs::rename(&a, &b).unwrap();
            assert!(!cache.contains(&b));
            cache.moved(&a, &b, false);
            assert_eq!(cache.get(&b).as_deref(), Some(&b"thumb"[..]));
            fs::copy(&b, &c).unwrap();
            let f = fs::File::options().write(true).open(&c).unwrap();
            f.set_modified(fs::metadata(&b).unwrap().modified().unwrap()).unwrap();
            drop(f);
            cache.moved(&b, &c, true);
            assert!(cache.contains(&b) && cache.contains(&c));
            fs::remove_file(&b).unwrap();
            fs::remove_file(&c).unwrap();
            // Nothing cached, or the file is gone: nothing happens.
            cache.moved(&a, &tmp.path().join("missing.jpg"), false);
        }
    }

    #[test]
    fn thumbnails_follow_a_folder_move_and_copy() {
        let tmp = tempfile::tempdir().unwrap();
        for cache in [ThumbCache::new(tmp.path().join("cache")), ThumbCache::memory()] {
            let (a, b, c) = (tmp.path().join("A"), tmp.path().join("B"), tmp.path().join("C"));
            fs::create_dir_all(a.join("deep")).unwrap();
            let (x, y) = (a.join("x.jpg"), a.join("deep").join("y.jpg"));
            fs::write(&x, b"x").unwrap();
            fs::write(&y, b"y").unwrap();
            cache.put(&stat_key(&x).unwrap(), b"tx".to_vec()).unwrap();
            cache.put(&stat_key(&y).unwrap(), b"ty".to_vec()).unwrap();
            fs::rename(&a, &b).unwrap();
            cache.moved_tree(&a, &b, false);
            assert_eq!(cache.get(&b.join("deep").join("y.jpg")).as_deref(), Some(&b"ty"[..]));
            assert_eq!(cache.get(&b.join("x.jpg")).as_deref(), Some(&b"tx"[..]));
            // A copy keeps both (the copy has the same size and time).
            fs::create_dir_all(c.join("deep")).unwrap();
            for rel in ["x.jpg", "deep\\y.jpg"] {
                fs::copy(b.join(rel), c.join(rel)).unwrap();
                let f = fs::File::options().write(true).open(c.join(rel)).unwrap();
                f.set_modified(fs::metadata(b.join(rel)).unwrap().modified().unwrap()).unwrap();
            }
            cache.moved_tree(&b, &c, true);
            assert!(cache.contains(&b.join("x.jpg")) && cache.contains(&c.join("deep").join("y.jpg")));
            fs::remove_dir_all(&b).unwrap();
            fs::remove_dir_all(&c).unwrap();
        }
    }

    #[test]
    fn mosaic_cells_fill_the_square_without_overlap() {
        for n in 1..=5 {
            let cells = mosaic_layout(n, 480);
            assert_eq!(cells.len(), n.min(4));
            for &(x, y, w, h) in &cells {
                assert!(x + w <= 480 && y + h <= 480, "{n}: {cells:?}");
            }
        }
        assert_eq!(mosaic_layout(1, 480), vec![(0, 0, 480, 480)]);
        assert_eq!(mosaic_layout(4, 480)[3], (242, 242, 238, 238));
    }

    #[test]
    fn folders_get_a_mosaic_or_fail_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(dir.path().join("cache"));
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        assert!(matches!(process(&cache, &photos, Urgency::Background), Err(MediaError::Unsupported(_))));
        for (i, c) in [[255u8, 0, 0], [0, 255, 0], [0, 0, 255]].iter().enumerate() {
            image::RgbImage::from_pixel(64, 48, image::Rgb(*c)).save(photos.join(format!("{i}.png"))).unwrap();
        }
        process(&cache, &photos, Urgency::Background).unwrap();
        let img = image::load_from_memory(&cache.get(&photos).unwrap()).unwrap().into_rgb8();
        assert_eq!(img.dimensions(), (THUMB_EDGE, THUMB_EDGE));
        let near = |p: &image::Rgb<u8>, c: [u8; 3]| p.0.iter().zip(c).all(|(a, b)| (*a as i32 - b as i32).abs() < 40);
        // One big red on the left, green top right, blue bottom right.
        assert!(near(img.get_pixel(100, 240), [255, 0, 0]));
        assert!(near(img.get_pixel(360, 100), [0, 255, 0]));
        assert!(near(img.get_pixel(360, 380), [0, 0, 255]));
        // The members' own thumbnails were made on the way, so entering the folder is instant.
        for i in 0..3 {
            assert!(cache.contains(&photos.join(format!("{i}.png"))));
        }
    }

    #[test]
    fn mosaic_uses_natural_name_order() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("p");
        fs::create_dir(&photos).unwrap();
        for n in ["IMG_10.png", "IMG_2.png", "img_1.png", "notes.txt"] {
            fs::write(photos.join(n), b"x").unwrap();
        }
        let names: Vec<String> = mosaic_members(&photos).unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["img_1.png", "IMG_2.png", "IMG_10.png"]);
    }

    #[test]
    fn a_folder_without_pictures_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(dir.path().join("cache"));
        let empty = dir.path().join("docs");
        fs::create_dir(&empty).unwrap();
        fs::write(empty.join("a.txt"), b"x").unwrap();
        assert!(matches!(process(&cache, &empty, Urgency::Background), Err(MediaError::Unsupported(_))));
        let key = stat_key(&empty).unwrap();
        assert!(dir.path().join("cache").join(format!("{key}.none")).is_file());
        assert!(cache.has_negative(&key));
        // A fresh cache (next session) finds the marker on disk, and the index after prune.
        let again = ThumbCache::new(dir.path().join("cache"));
        assert!(again.has_negative(&key));
        let pruned = ThumbCache::new(dir.path().join("cache"));
        pruned.prune(u64::MAX);
        assert!(pruned.has_negative(&key));
        assert!(matches!(process(&pruned, &empty, Urgency::Background), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn a_folder_whose_pictures_fail_is_not_remembered_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(dir.path().join("cache"));
        let photos = dir.path().join("heic");
        fs::create_dir(&photos).unwrap();
        // Pictures by name that no decoder can read (like HEIC without the extension).
        fs::write(photos.join("a.png"), b"not a png").unwrap();
        fs::write(photos.join("b.png"), b"not a png").unwrap();
        let err = process(&cache, &photos, Urgency::Background).unwrap_err();
        assert!(!matches!(err, MediaError::Unsupported(_)), "{err:?}");
        let key = stat_key(&photos).unwrap();
        assert!(!cache.has_negative(&key));
        assert!(!dir.path().join("cache").join(format!("{key}.none")).exists());
        // Once the pictures can be read (extension installed), the same folder version gets its mosaic.
        write_png(&photos.join("a.png"), 32);
        assert_eq!(stat_key(&photos).unwrap(), key, "rewriting a file keeps the folder's version");
        process(&cache, &photos, Urgency::Background).unwrap();
        assert!(cache.has_key(&key));
    }

    #[test]
    fn transparent_pixels_get_a_checkerboard() {
        let opaque = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        assert_eq!(on_checkerboard(opaque.clone()), opaque);
        let mut img = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 0]));
        img.put_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        let out = on_checkerboard(img);
        assert_eq!(out.get_pixel(0, 0).0, [0x9a, 0x9a, 0x9a, 255]);
        assert_eq!(out.get_pixel(8, 0).0, [0xb8, 0xb8, 0xb8, 255]);
        assert_eq!(out.get_pixel(8, 8).0, [0x9a, 0x9a, 0x9a, 255]);
        assert_eq!(out.get_pixel(1, 1).0, [0, 0, 0, 255]);
    }

    fn write_png(path: &Path, side: u32) {
        let img = image::RgbaImage::from_fn(side, side, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        });
        img.save(path).unwrap();
    }

    fn queue_with_channel(cache: Arc<ThumbCache>, workers: usize) -> (ThumbQueue, mpsc::Receiver<ThumbEvent>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let q = ThumbQueue::new(cache, workers, move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        (q, rx)
    }

    #[test]
    fn key_changes_with_size_or_mtime() {
        let p = Path::new("C:\\a\\b.jpg");
        let k = cache_key(p, 10, 100);
        assert_eq!(k.len(), 16);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(k, cache_key(p, 10, 100));
        assert_ne!(k, cache_key(p, 11, 100));
        assert_ne!(k, cache_key(p, 10, 101));
    }

    #[test]
    fn key_is_case_insensitive_on_path() {
        assert_eq!(
            cache_key(Path::new("C:\\Photos\\IMG.JPG"), 5, 5),
            cache_key(Path::new("c:\\photos\\img.jpg"), 5, 5)
        );
    }

    #[test]
    fn enqueue_produces_ready_and_cached_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        assert!(!cache.is_memory_only());
        let (q, rx) = queue_with_channel(cache.clone(), 2);
        let paths: Vec<PathBuf> = (0..3)
            .map(|i| {
                let p = dir.path().join(format!("{i}.png"));
                write_png(&p, 300);
                p
            })
            .collect();
        q.open_view(V, dir.path());
        q.enqueue(V, paths.clone(), Priority::Visible);
        let mut ready = HashSet::new();
        for _ in 0..3 {
            match rx.recv_timeout(T).unwrap() {
                ThumbEvent::Ready { path } => {
                    ready.insert(path);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        for p in &paths {
            assert!(ready.contains(&p.to_string_lossy().to_string()));
            let bytes = cache.get(p).unwrap();
            assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
            let md = fs::metadata(p).unwrap();
            let m = crate::scan::modified_ms(&md);
            assert!(cache.has_version(p, md.len(), m));
            assert_eq!(cache.get_version(p, md.len(), m).unwrap(), bytes);
            assert!(cache.get_version(p, md.len() + 1, m).is_none());
        }
    }

    #[test]
    fn visible_jumps_ahead_of_background() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let (q, rx) = queue_with_channel(cache, 1);
        let bg: Vec<PathBuf> = (0..50)
            .map(|i| {
                let p = dir.path().join(format!("bg{i}.png"));
                write_png(&p, 256);
                p
            })
            .collect();
        let vis = bg[40].clone();
        q.open_view(V, dir.path());
        q.enqueue(V, bg, Priority::Background);
        // A background path asked for as visible is promoted, not queued twice.
        q.enqueue(V, vec![vis.clone()], Priority::Visible);
        let vis_s = vis.to_string_lossy().to_string();
        let first_two: Vec<ThumbEvent> = (0..2).map(|_| rx.recv_timeout(T).unwrap()).collect();
        assert!(
            first_two.iter().any(|e| matches!(e, ThumbEvent::Ready { path } if *path == vis_s)),
            "visible not in first two: {first_two:?}"
        );
        let mut seen = 2;
        while seen < 50 {
            match rx.recv_timeout(T).unwrap() {
                ThumbEvent::Ready { path } => assert_ne!(path, vis_s, "promoted path decoded twice"),
                other => panic!("unexpected {other:?}"),
            }
            seen += 1;
        }
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn state_promotes_lazily_and_skips_stale_entries() {
        let mut st = state_with(&[V]);
        let p = |s: &str| PathBuf::from(s);
        for s in ["a", "b", "c"] {
            st.push_background(V, p(s));
        }
        st.push_visible(V, p("c"));
        st.push_background(V, p("c")); // already queued: ignored
        assert_eq!(st.pop(), Some(p("c")));
        assert_eq!(st.pop(), Some(p("a")));
        assert_eq!(st.pop(), Some(p("b")));
        assert_eq!(st.pop(), None); // the stale background copy of "c" was skipped
        st.in_flight.insert(p("x"));
        st.push_visible(V, p("x"));
        assert_eq!(st.pop(), None, "a path in flight is not queued again");
    }

    #[test]
    fn replacing_the_visible_tier_keeps_what_left_the_screen() {
        let mut st = state_with(&[V]);
        let p = |s: &str| PathBuf::from(s);
        st.push_background(V, p("bg"));
        st.push_visible(V, p("a"));
        st.push_visible(V, p("b"));
        st.replace_visible(V, vec![p("c"), p("b")]);
        assert_eq!(st.pop(), Some(p("c")));
        assert_eq!(st.pop(), Some(p("b")));
        assert_eq!(st.take(), Some((p("bg"), Urgency::Background)));
        assert_eq!(st.pop(), Some(p("a")), "left the screen: kept as background");
        assert_eq!(st.pop(), None);
    }

    #[test]
    fn set_visible_orders_work_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let (q, rx) = queue_with_channel(cache, 1);
        let files: Vec<PathBuf> = (0..30)
            .map(|i| {
                let p = dir.path().join(format!("{i}.png"));
                write_png(&p, 200);
                p
            })
            .collect();
        let generation = q.open_view(V, dir.path());
        q.enqueue_uncached(V, files.clone(), generation);
        q.set_visible(V, vec![files[29].clone(), files[28].clone()]);
        let mut done = Vec::new();
        while done.len() < 30 {
            if let ThumbEvent::Ready { path } = rx.recv_timeout(T).unwrap() {
                done.push(path);
            }
        }
        let pos = |p: &PathBuf| done.iter().position(|d| *d == p.to_string_lossy()).unwrap();
        assert!(pos(&files[29]) <= 2 && pos(&files[28]) <= 2, "{done:?}");
        assert_eq!(q.waiting(), 0);
    }

    #[test]
    fn opening_another_folder_drops_the_old_folders_work() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let (q, rx) = queue_with_channel(cache, 1);
        let old_dir = dir.path().join("old");
        let new_dir = dir.path().join("new");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&new_dir).unwrap();
        let seed = old_dir.join("seed.png");
        write_png(&seed, 512);
        let old: Vec<PathBuf> = (0..200)
            .map(|i| {
                let p = old_dir.join(format!("{i}.png"));
                std::fs::copy(&seed, &p).unwrap();
                p
            })
            .collect();
        let new: Vec<PathBuf> = (0..3)
            .map(|i| {
                let p = new_dir.join(format!("{i}.png"));
                write_png(&p, 128 + i);
                p
            })
            .collect();
        q.open_view(V, &old_dir);
        q.enqueue(V, old[..100].to_vec(), Priority::Background);
        q.enqueue(V, old[100..].to_vec(), Priority::Visible);
        q.open_view(V, &new_dir);
        q.enqueue(V, new, Priority::Visible);
        let new_prefix = new_dir.to_string_lossy().to_string();
        let mut new_done = 0;
        let mut old_done = 0;
        while new_done < 3 {
            match rx.recv_timeout(T).unwrap() {
                ThumbEvent::Ready { path } | ThumbEvent::Failed { path, .. } => {
                    if path.starts_with(&new_prefix) {
                        new_done += 1;
                    } else {
                        old_done += 1;
                    }
                }
            }
        }
        assert!(old_done < 20, "{old_done} old items completed");
        let generation = q.open_view(V, &old_dir);
        q.enqueue_uncached(V, vec![seed.clone()], generation);
        q.open_view(V, &old_dir);
        assert_eq!(q.waiting(), 0);
    }

    #[test]
    fn enqueue_uncached_of_an_older_folder_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let (q, rx) = queue_with_channel(cache, 1);
        let a = dir.path().join("a.png");
        let b = dir.path().join("b.png");
        write_png(&a, 64);
        write_png(&b, 64);
        let folder_a = q.open_view(V, &dir.path().join("A"));
        let folder_b = q.open_view(V, &dir.path().join("B")); // B opened while A's setup still waited
        q.enqueue_uncached(V, vec![a], folder_a);
        q.enqueue_uncached(V, vec![b.clone()], folder_b);
        match rx.recv_timeout(T).unwrap() {
            ThumbEvent::Ready { path } => assert_eq!(path, b.to_string_lossy()),
            other => panic!("unexpected {other:?}"),
        }
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "A's work was queued");
        assert_eq!(q.waiting(), 0);
    }

    #[test]
    fn set_visible_leaves_requested_work_in_front_of_the_background() {
        let mut st = state_with(&[V]);
        let p = |n: &str| PathBuf::from(n);
        for n in ["bg0", "bg1", "bg2"] {
            st.push_background(V, p(n));
        }
        st.push_requested(p("dup1"));
        st.push_requested(p("dup2"));
        st.push_visible(V, p("grid1"));
        // The grid re-sends its on-screen set after a folder change, once empty, once with a
        // tile that is also a requested path.
        st.replace_visible(V, vec![]);
        st.replace_visible(V, vec![p("grid2"), p("dup1")]);
        let order: Vec<PathBuf> = std::iter::from_fn(|| st.pop()).collect();
        assert_eq!(order, [p("grid2"), p("dup1"), p("dup2"), p("bg0"), p("bg1"), p("bg2"), p("grid1")]);
    }

    #[test]
    fn each_view_keeps_its_own_work() {
        let mut st = state_with(&["left", "right"]);
        let p = |n: &str| PathBuf::from(n);
        st.push_background("left", p("l-bg"));
        st.push_background("right", p("r-bg"));
        st.replace_visible("left", vec![p("l1"), p("l2")]);
        st.replace_visible("right", vec![p("r1")]);
        // The left pane scrolls: only its own visible tier is replaced.
        st.replace_visible("left", vec![p("l3")]);
        assert_eq!(st.waiting(), 6);
        let order: Vec<PathBuf> = std::iter::from_fn(|| st.pop()).collect();
        // On screen first (the front view first), then the background the same way; what left the
        // left pane's screen waits in its background.
        assert_eq!(order, [p("l3"), p("r1"), p("l-bg"), p("l1"), p("l2"), p("r-bg")]);
    }

    #[test]
    fn the_view_in_front_is_worked_first() {
        let mut st = state_with(&["left", "right"]);
        let p = |n: &str| PathBuf::from(n);
        st.replace_visible("left", vec![p("l1")]);
        st.replace_visible("right", vec![p("r1")]);
        st.push_background("left", p("l-bg"));
        st.push_background("right", p("r-bg"));
        st.focus_view("right");
        st.focus_view("gone"); // not open: nothing changes
        let order: Vec<PathBuf> = std::iter::from_fn(|| st.pop()).collect();
        assert_eq!(order, [p("r1"), p("l1"), p("r-bg"), p("l-bg")]);
    }

    #[test]
    fn closing_a_view_drops_only_its_own_work() {
        let mut st = state_with(&["tab1", "tab2"]);
        let p = |n: &str| PathBuf::from(n);
        st.replace_visible("tab1", vec![p("a1")]);
        st.push_background("tab1", p("a-bg"));
        st.replace_visible("tab2", vec![p("b1")]);
        st.push_background("tab2", p("b-bg"));
        st.close_view("tab1");
        let order: Vec<PathBuf> = std::iter::from_fn(|| st.pop()).collect();
        assert_eq!(order, [p("b1"), p("b-bg")]);
        // Work for a view that is not open is not queued (a late request of a closed tab).
        st.push_visible("tab1", p("late"));
        st.push_background("tab1", p("late-bg"));
        st.replace_visible("tab1", vec![p("late")]);
        assert_eq!(st.waiting(), 0);
    }

    #[test]
    fn a_file_shown_in_two_views_is_made_once() {
        let mut st = State::default();
        st.open_view("left", Path::new("C:\\Photos"));
        st.open_view("right", Path::new("C:\\Photos"));
        let p = |n: &str| PathBuf::from(format!("C:\\Photos\\{n}"));
        st.replace_visible("left", vec![p("a"), p("b")]);
        st.replace_visible("right", vec![p("b"), p("c")]);
        let order: Vec<PathBuf> = std::iter::from_fn(|| st.pop()).collect();
        assert_eq!(order, [p("a"), p("b"), p("c")]);
    }

    #[test]
    fn requested_work_lives_while_a_view_shows_its_folder() {
        let mut st = State::default();
        st.open_view("left", Path::new("C:\\Photos"));
        st.open_view("right", Path::new("C:\\Photos\\"));
        st.push_requested(PathBuf::from("C:\\Photos\\sub\\dup.jpg"));
        st.push_requested(PathBuf::from("c:/photos/strip.jpg"));
        // The left pane goes elsewhere; the right one still shows the folder.
        st.open_view("left", Path::new("D:\\Other"));
        assert_eq!(st.waiting(), 2);
        // A folder whose name merely starts the same is another folder.
        st.open_view("right", Path::new("C:\\Photos2"));
        assert_eq!(st.waiting(), 0);
        assert_eq!(st.pop(), None);

        st.push_requested(PathBuf::from("D:\\Other\\a.jpg"));
        st.close_view("left");
        assert_eq!(st.pop(), None, "the last view of the folder closed");
    }

    #[test]
    fn a_request_promotes_waiting_work() {
        let mut st = state_with(&[V]);
        let p = |n: &str| PathBuf::from(n);
        st.push_background(V, p("a"));
        st.push_background(V, p("b"));
        st.push_visible(V, p("c"));
        st.push_requested(p("b"));
        st.push_requested(p("c"));
        st.replace_visible(V, vec![]);
        let order: Vec<PathBuf> = std::iter::from_fn(|| st.pop()).collect();
        assert_eq!(order, [p("b"), p("c"), p("a")]);
    }

    #[test]
    fn listing_again_keeps_requested_work_and_another_folder_drops_it() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let q = ThumbQueue::idle(cache);
        let p = |n: &str| dir.path().join(n);
        let generation = q.open_view(V, dir.path());
        q.enqueue_uncached(V, vec![p("bg")], generation);
        q.enqueue(V, vec![p("dup")], Priority::Requested);
        q.set_visible(V, vec![p("tile")]);
        assert_eq!(q.waiting(), 3);

        let refreshed = q.open_view(V, dir.path());
        assert_ne!(refreshed, generation);
        q.enqueue_uncached(V, vec![p("stale")], generation); // the older listing's setup
        q.enqueue_uncached(V, vec![p("bg")], refreshed);
        q.set_visible(V, vec![p("tile")]);
        let order: Vec<PathBuf> = std::iter::from_fn(|| q.pop_waiting()).collect();
        assert_eq!(order, [p("tile"), p("dup"), p("bg")]);

        q.enqueue(V, vec![p("dup")], Priority::Requested);
        q.set_visible(V, vec![p("tile")]);
        q.open_view(V, &dir.path().join("elsewhere"));
        assert_eq!(q.waiting(), 0);
        assert_eq!(q.pop_waiting(), None);

        // A closed view takes its work with it, and late work for it is not queued.
        let generation = q.open_view(V, dir.path());
        q.set_visible(V, vec![p("tile")]);
        q.close_view(V);
        q.enqueue_uncached(V, vec![p("bg")], generation);
        q.set_visible(V, vec![p("tile")]);
        assert_eq!(q.waiting(), 0);
    }

    #[test]
    fn wide_gamut_thumbnails_keep_their_profile() {
        use image::ImageDecoder;
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(dir.path().join("thumbs"));
        let p3 = crate::icc::tests::profile("Display P3", 0);
        let photo = dir.path().join("p3.jpg");
        let jpeg = encode_jpeg(&image::RgbaImage::from_pixel(600, 400, image::Rgba([250, 10, 10, 255])), 90, BG);
        std::fs::write(&photo, crate::icc::embed_in_jpeg(jpeg, &p3)).unwrap();
        process(&cache, &photo, Urgency::Background).unwrap();
        let thumb = cache.get(&photo).unwrap();
        let mut d = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(thumb)).unwrap();
        assert_eq!(d.icc_profile().unwrap(), Some(p3));
        // An sRGB photo's thumbnail carries none.
        let plain = dir.path().join("plain.png");
        write_png(&plain, 64);
        process(&cache, &plain, Urgency::Background).unwrap();
        let mut d = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(cache.get(&plain).unwrap())).unwrap();
        assert_eq!(d.icc_profile().unwrap(), None);
    }

    #[test]
    fn enqueue_cached_path_emits_ready_without_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let (q, rx) = queue_with_channel(cache, 1);
        let p = dir.path().join("a.png");
        write_png(&p, 100);
        let ps = p.to_string_lossy().to_string();
        q.open_view(V, dir.path());
        for priority in [Priority::Visible, Priority::Background] {
            q.enqueue(V, vec![p.clone()], priority);
            match rx.recv_timeout(T).unwrap() {
                ThumbEvent::Ready { path } => assert_eq!(path, ps),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn broken_file_emits_failed_and_worker_continues() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let (q, rx) = queue_with_channel(cache, 1);
        let bad = dir.path().join("bad.jpg");
        std::fs::write(&bad, b"").unwrap();
        let good = dir.path().join("good.png");
        write_png(&good, 64);
        q.open_view(V, dir.path());
        q.enqueue(V, vec![bad.clone(), good.clone()], Priority::Visible);
        let mut failed = 0;
        let mut ready = 0;
        for _ in 0..2 {
            match rx.recv_timeout(T).unwrap() {
                ThumbEvent::Failed { path, .. } => {
                    assert_eq!(path, bad.to_string_lossy());
                    failed += 1;
                }
                ThumbEvent::Ready { path } => {
                    assert_eq!(path, good.to_string_lossy());
                    ready += 1;
                }
            }
        }
        assert_eq!((failed, ready), (1, 1));
    }

    fn age(f: &Path, secs_ago: u64) {
        let t = SystemTime::now() - Duration::from_secs(secs_ago);
        std::fs::OpenOptions::new().write(true).open(f).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn prune_removes_least_recently_accessed_and_loads_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let tdir = dir.path().join("thumbs");
        let cache = ThumbCache::new(tdir.clone());
        for (i, n) in ["a", "b", "c"].iter().enumerate() {
            let f = tdir.join(format!("{n}.sealed"));
            std::fs::write(&f, vec![0u8; 1000]).unwrap();
            age(&f, 100 - i as u64 * 10);
        }
        let old_marker = tdir.join("d.none");
        std::fs::write(&old_marker, b"").unwrap();
        age(&old_marker, 40 * 24 * 3600);
        cache.prune(2000);
        assert!(!tdir.join("a.sealed").exists());
        assert!(tdir.join("b.sealed").exists());
        assert!(tdir.join("c.sealed").exists());
        assert!(!old_marker.exists());
        // The index answers without touching the disk now: a file added behind its back is not seen.
        assert!(cache.has_key("b") && !cache.has_key("a"));
        std::fs::write(tdir.join("e.sealed"), b"x").unwrap();
        assert!(!cache.has_key("e"));
    }

    #[test]
    fn nothing_readable_is_kept_and_old_readable_pictures_are_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let tdir = dir.path().join("thumbs");
        fs::create_dir(&tdir).unwrap();
        let jpeg = |n: u8| [&[0xFF, 0xD8, 0xFF, 0xE0][..], &[n; 500]].concat();
        // What an older Lumen left: two pictures and the rest of an interrupted write.
        fs::write(tdir.join("old.jpg"), jpeg(1)).unwrap();
        age(&tdir.join("old.jpg"), 5000);
        fs::write(tdir.join("newer.jpg"), jpeg(2)).unwrap();
        fs::write(tdir.join("x.jpg.ThreadId(7).tmp"), jpeg(3)).unwrap();
        let cache = ThumbCache::new(tdir.clone());
        cache.put("made", jpeg(4)).unwrap();
        // Made again before the old one was reached: the new one stays.
        cache.put("newer", jpeg(5)).unwrap();
        let used = fs::metadata(tdir.join("old.jpg")).unwrap().modified().unwrap();
        cache.prune(u64::MAX);
        assert_eq!(fs::metadata(tdir.join("old.sealed")).unwrap().modified().unwrap(), used, "the order of use is kept");
        for (key, n) in [("old", 1), ("newer", 5), ("made", 4)] {
            assert_eq!(cache.get_key(key), Some(jpeg(n)), "{key}");
        }
        for f in fs::read_dir(&tdir).unwrap().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            assert!(name.ends_with(".sealed") || name == sealed::KEY_FILE, "{name}");
            assert!(!fs::read(f.path()).unwrap().windows(3).any(|w| w == [0xFF, 0xD8, 0xFF]) , "{name} is readable");
        }
        // A damaged file is a miss, not an error.
        fs::write(tdir.join("made.sealed"), b"junk").unwrap();
        assert_eq!(cache.get_key("made"), None);
        assert!(!cache.has_key("made"));
    }

    #[test]
    fn get_touches_a_key_once_per_session() {
        let dir = tempfile::tempdir().unwrap();
        let tdir = dir.path().join("thumbs");
        let cache = ThumbCache::new(tdir.clone());
        let f = tdir.join("k.sealed");
        cache.put("k", b"jpeg".to_vec()).unwrap();
        lock(&cache.touched).clear();
        age(&f, 1000);
        let before = fs::metadata(&f).unwrap().modified().unwrap();
        assert_eq!(cache.get_key("k").unwrap(), b"jpeg");
        let touched = fs::metadata(&f).unwrap().modified().unwrap();
        assert!(touched > before);
        age(&f, 1000);
        let aged = fs::metadata(&f).unwrap().modified().unwrap();
        assert_eq!(cache.get_key("k").unwrap(), b"jpeg");
        assert_eq!(fs::metadata(&f).unwrap().modified().unwrap(), aged, "second get wrote again");
    }

    #[test]
    fn memory_only_when_dir_unwritable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plain");
        std::fs::write(&file, b"x").unwrap();
        let cache = Arc::new(ThumbCache::new(file.join("thumbs")));
        assert!(cache.is_memory_only());
        let img = dir.path().join("i.png");
        write_png(&img, 100);
        let (q, rx) = queue_with_channel(cache.clone(), 1);
        q.open_view(V, dir.path());
        q.enqueue(V, vec![img.clone()], Priority::Visible);
        assert!(matches!(rx.recv_timeout(T).unwrap(), ThumbEvent::Ready { .. }));
        let bytes = cache.get(&img).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn batcher_coalesces_events() {
        let (tx, rx) = mpsc::channel();
        let b = EventBatcher::new(Duration::from_millis(100), move |batch| {
            let _ = tx.send(batch);
        });
        b.push(ThumbEvent::Ready { path: "a".into() });
        let first = rx.recv_timeout(T).unwrap();
        assert_eq!(first.ready, ["a"]);
        // Sent while the batcher waits out its interval: arrives together.
        for i in 0..50 {
            b.push(ThumbEvent::Ready { path: format!("r{i}") });
        }
        b.push(ThumbEvent::Failed { path: "bad".into(), error: MediaError::Decode("x".into()) });
        let second = rx.recv_timeout(T).unwrap();
        assert_eq!(second.ready.len(), 50);
        assert_eq!(second.failed, [ThumbFailure { path: "bad".into(), error: MediaError::Decode("x".into()) }]);
        b.push(ThumbEvent::Ready { path: "last".into() });
        drop(b); // flushes
        let mut rest: Vec<String> = Vec::new();
        while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
            rest.extend(batch.ready);
        }
        assert_eq!(rest, ["last"]);
        let v = serde_json::to_value(ThumbBatch { ready: vec!["p".into()], failed: vec![] }).unwrap();
        assert_eq!(v["ready"][0], "p");
    }
}
