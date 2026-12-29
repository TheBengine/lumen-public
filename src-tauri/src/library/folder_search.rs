//! The folders a library search finds by name. Lumen keeps no index of folders, so they come from
//! two places: the folders it knows (recent, pinned, and those of rated, tagged and edited files),
//! and a short look on disk below the open folder, the recent and pinned ones and Windows' own
//! (Pictures, Videos, ...), nearest folders first.

use super::key;
use crate::db::Db;
use crate::error::MediaError;
use crate::scan::{self, FolderEntry};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Most folders a search returns.
pub const MAX_FOLDERS: usize = 500;
/// How long the look on disk may take.
pub const LOOK_TIME: Duration = Duration::from_secs(1);
/// Folders listed at the same time.
const THREADS: usize = 8;

#[derive(Debug, Default)]
pub struct FolderHits {
    pub folders: Vec<FolderEntry>,
    /// There may be more: the time ran out, or there were more than `MAX_FOLDERS`.
    pub cut: bool,
}

/// The words of a search, as names are compared with them.
pub fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(key).collect()
}

/// Whether a folder's name has every word (as file names are matched).
fn name_matches(name: &str, words: &[String]) -> bool {
    let name = key(name);
    words.iter().all(|w| name.contains(w.as_str()))
}

/// Identity of a folder path, whatever its case and trailing separator.
fn path_key(path: &str) -> String {
    key(path.trim_end_matches('\\'))
}

impl Db {
    /// Known folders whose name has every word: the recent and pinned ones, and every folder on
    /// the way to a rated, tagged or edited file. Does not touch the disk.
    pub fn folder_candidates(&self, words: &[String]) -> Result<Vec<String>, MediaError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut add = |path: &str| {
            // Every folder on the way up, until one that was looked at before.
            let mut at = path.trim_end_matches('\\');
            while !at.is_empty() && seen.insert(key(at)) {
                let Some((parent, name)) = at.rsplit_once('\\') else { break };
                // `\\server\share` is a root: neither part is a folder.
                if at.starts_with("\\\\") && at.matches('\\').count() < 4 {
                    break;
                }
                if name_matches(name, words) {
                    out.push(at.to_string());
                }
                at = parent;
            }
        };
        for sql in ["SELECT path FROM recent_folders ORDER BY last_opened DESC", "SELECT path FROM pinned ORDER BY pos"] {
            let mut stmt = self.conn.prepare(sql)?;
            for path in stmt.query_map([], |r| r.get::<_, String>(0))? {
                add(&path?);
            }
        }
        let mut stmt = self.conn.prepare("SELECT path FROM files WHERE missing_since_ms IS NULL")?;
        for path in stmt.query_map([], |r| r.get::<_, String>(0))? {
            if let Some((folder, _)) = path?.rsplit_once('\\') {
                add(folder);
            }
        }
        Ok(out)
    }
}

/// The folders directly in `dir`: those that match, and those to look in next. A link is listed
/// but not followed (it could lead back), nor is a folder that is only in the cloud.
fn look_in(dir: &Path, words: &[String]) -> (Vec<FolderEntry>, Vec<PathBuf>) {
    let (mut hits, mut next) = (Vec::new(), Vec::new());
    let items = match std::fs::read_dir(dir) {
        Ok(items) => items,
        Err(e) => {
            eprintln!("lumen: folder search skips {}: {e}", dir.display());
            return (hits, next);
        }
    };
    for item in items.flatten() {
        let Ok(kind) = item.file_type() else { continue };
        if kind.is_file() {
            continue;
        }
        let Ok(md) = scan::dir_entry_metadata(&item) else { continue };
        if !md.is_dir() || scan::is_left_out(&md) {
            continue;
        }
        let path = item.path();
        if name_matches(&item.file_name().to_string_lossy(), words) {
            hits.push(scan::folder_entry(&path, &md));
        }
        if !kind.is_symlink() && !crate::cloud::folder_online_only(&md) {
            next.push(path);
        }
    }
    (hits, next)
}

/// Folders below `roots` whose name has every word, nearest first, until `deadline`.
pub fn look_below(roots: &[String], words: &[String], deadline: Instant) -> FolderHits {
    let mut seen = HashSet::new();
    let mut out = FolderHits::default();
    let mut found = HashSet::new();
    let mut level: Vec<PathBuf> = roots.iter().filter(|r| seen.insert(path_key(r))).map(PathBuf::from).collect();
    while !level.is_empty() {
        let at = AtomicUsize::new(0);
        let late = AtomicBool::new(false);
        let results = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..THREADS.min(level.len()) {
                s.spawn(|| {
                    while let Some(dir) = level.get(at.fetch_add(1, Ordering::Relaxed)) {
                        if Instant::now() >= deadline {
                            late.store(true, Ordering::Relaxed);
                            return;
                        }
                        let looked = look_in(dir, words);
                        results.lock().unwrap_or_else(|e| e.into_inner()).push(looked);
                    }
                });
            }
        });
        let mut next = Vec::new();
        for (hits, below) in results.into_inner().unwrap_or_else(|e| e.into_inner()) {
            out.folders.extend(hits.into_iter().filter(|f| found.insert(path_key(&f.path))));
            next.extend(below.into_iter().filter(|p| seen.insert(path_key(&p.to_string_lossy()))));
        }
        if late.into_inner() || out.folders.len() > MAX_FOLDERS {
            out.cut = true;
            break;
        }
        level = next;
    }
    out
}

/// Everything a search finds: the look on disk, then the `known` folders it did not come past
/// that are there now (`available` answers for all paths at once, so an offline share is not
/// waited for).
pub fn find_folders(
    known: Vec<String>,
    roots: &[String],
    words: &[String],
    look_time: Duration,
    available: impl Fn(&[String]) -> Vec<bool>,
) -> FolderHits {
    let there = available(roots);
    let roots: Vec<String> = roots.iter().zip(there).filter(|(_, there)| *there).map(|(r, _)| r.clone()).collect();
    let mut out = look_below(&roots, words, Instant::now() + look_time);
    let found: HashSet<String> = out.folders.iter().map(|f| path_key(&f.path)).collect();
    let mut rest: Vec<String> = known.into_iter().filter(|p| !found.contains(&path_key(p))).collect();
    if rest.len() > MAX_FOLDERS {
        rest.truncate(MAX_FOLDERS);
        out.cut = true;
    }
    let there = available(&rest);
    for (path, _) in rest.iter().zip(there).filter(|(_, there)| *there) {
        match std::fs::metadata(path) {
            Ok(md) if !scan::is_left_out(&md) => out.folders.push(scan::folder_entry(Path::new(path), &md)),
            Ok(_) => {}
            Err(e) => eprintln!("lumen: folder search skips {path}: {e}"),
        }
    }
    if out.folders.len() > MAX_FOLDERS {
        out.folders.truncate(MAX_FOLDERS);
        out.cut = true;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::FileStat;

    fn names(hits: &FolderHits) -> Vec<String> {
        let mut n: Vec<String> = hits.folders.iter().map(|f| f.name.clone()).collect();
        n.sort();
        n
    }

    fn there(paths: &[String]) -> Vec<bool> {
        paths.iter().map(|p| Path::new(p).is_dir()).collect()
    }

    #[test]
    fn looks_below_every_root_once() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["Ferie 2024\\Strand", "a\\b\\ferie gammel", "a\\\u{c6}bler"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        std::fs::write(dir.path().join("ferie.jpg"), b"x").unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        // A root inside another one, and one in other letters: nothing is found twice.
        let roots = [root.clone(), format!("{root}\\a"), root.to_uppercase()];
        let find = |text: &str| names(&look_below(&roots, &words(text), Instant::now() + Duration::from_secs(30)));
        assert_eq!(find("ferie"), ["Ferie 2024", "ferie gammel"]);
        assert_eq!(find("2024 FERIE"), ["Ferie 2024"]);
        assert_eq!(find("\u{e6}b"), ["\u{c6}bler"]);
        // Only the folder's own name counts, not the folders above it.
        assert_eq!(find("strand ferie"), Vec::<String>::new());
    }

    #[test]
    fn says_when_the_time_ran_out() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("x")).unwrap();
        let hits = look_below(&[dir.path().to_string_lossy().into_owned()], &words("x"), Instant::now());
        assert!(hits.cut && hits.folders.is_empty());
    }

    #[test]
    fn known_folders_come_from_recent_pinned_and_rated_files() {
        let db = Db::open_in_memory().unwrap();
        db.touch_recent("D:\\Ferie\\Dag 1").unwrap();
        db.pin_folder("E:\\ferie").unwrap();
        db.set_rating(&[("C:\\Fotos\\Ferie 2020\\a.jpg".into(), FileStat { size: 1, modified_ms: 1, id: None })], 3).unwrap();
        db.touch_recent("\\\\ferie\\ferie\\Arkiv").unwrap();
        let mut found = db.folder_candidates(&words("ferie")).unwrap();
        found.sort();
        // The server and share of a network path are not folders.
        assert_eq!(found, ["C:\\Fotos\\Ferie 2020", "D:\\Ferie", "E:\\ferie"]);
    }

    #[test]
    fn known_folders_are_added_once_and_only_while_they_are_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
        std::fs::create_dir_all(path("root\\trip a")).unwrap();
        std::fs::create_dir_all(path("trip b")).unwrap();
        let known = vec![path("root\\TRIP A"), path("trip b"), path("trip gone")];
        let hits = find_folders(known, &[path("root"), path("no root")], &words("trip"), Duration::from_secs(30), there);
        assert_eq!(names(&hits), ["trip a", "trip b"]);
        assert!(!hits.cut);
    }
}
