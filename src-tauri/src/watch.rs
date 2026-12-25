use crate::error::MediaError;
use crate::scan::{classify, entry_for, Entry};
use notify::event::{ModifyKind, RemoveKind, RenameMode};
use notify::{EventKind, RecursiveMode};
use notify_debouncer_full::{new_debouncer_opt, DebounceEventResult, DebouncedEvent, NoCache};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEBOUNCE_MS: u64 = 200;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderChange {
    pub added: Vec<Entry>,
    pub removed: Vec<String>,
    pub modified: Vec<Entry>,
    pub folders_changed: bool,
    /// Changes may have been lost (the watcher's buffer overflowed, or it reported an error):
    /// the folder must be listed again.
    pub rescan: bool,
}

impl FolderChange {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && !self.folders_changed && !self.rescan
    }

    fn rescan() -> FolderChange {
        FolderChange { rescan: true, ..FolderChange::default() }
    }
}

/// Dropping the watcher stops watching.
pub struct FolderWatcher {
    _debouncer: Box<dyn std::any::Any + Send>,
}

#[derive(Default, Clone, Copy)]
struct Touch {
    created: bool,
    removed: bool,
    modified: bool,
    removed_not_file: bool,
}

fn norm(s: &OsStr) -> String {
    s.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase()
}

fn compute_change(folder: &Path, events: &[DebouncedEvent]) -> FolderChange {
    let folder_norm = norm(folder.as_os_str());
    let mut touched: BTreeMap<OsString, Touch> = BTreeMap::new();
    for ev in events {
        // A rescan request, or an event that names no path: something happened that the watcher
        // could not describe, so the whole folder is listed again.
        if ev.need_rescan() || ev.paths.is_empty() {
            return FolderChange::rescan();
        }
        for (i, p) in ev.paths.iter().enumerate() {
            let Some(name) = p.file_name() else { continue };
            // Non-recursive: only direct children of the watched folder matter.
            match p.parent() {
                Some(parent) if norm(parent.as_os_str()) == folder_norm => {}
                _ => continue,
            }
            let t = touched.entry(name.to_os_string()).or_default();
            match ev.kind {
                EventKind::Create(_) => t.created = true,
                EventKind::Remove(k) => {
                    t.removed = true;
                    t.removed_not_file = !matches!(k, RemoveKind::File);
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::From)) => t.removed = true,
                EventKind::Modify(ModifyKind::Name(RenameMode::To)) => t.created = true,
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                    if i == 0 {
                        t.removed = true;
                    } else {
                        t.created = true;
                    }
                }
                EventKind::Modify(_) => t.modified = true,
                _ => {}
            }
        }
    }

    let mut out = FolderChange::default();
    for (name, t) in touched {
        let path: PathBuf = folder.join(&name);
        match std::fs::metadata(&path) {
            Ok(md) if md.is_dir() => {
                if t.created || t.removed {
                    out.folders_changed = true;
                }
            }
            Ok(_) => {
                let Some(entry) = entry_for(&path) else { continue };
                if t.created || t.removed {
                    out.added.push(entry);
                } else if t.modified {
                    out.modified.push(entry);
                }
            }
            Err(_) => {
                if !t.removed {
                    continue; // created and gone again within the window
                }
                if classify(&path).is_some() {
                    out.removed.push(path.to_string_lossy().into_owned());
                } else if t.removed_not_file {
                    out.folders_changed = true;
                }
            }
        }
    }
    out
}

impl FolderWatcher {
    pub fn start(
        path: &Path,
        on_change: impl Fn(FolderChange) + Send + 'static,
    ) -> Result<FolderWatcher, MediaError> {
        let folder = path.to_path_buf();
        let cb_folder = folder.clone();
        // No file-ID cache: it would open every file in the folder before watching starts, and
        // Lumen pairs renames itself from the From/To events.
        let mut debouncer = new_debouncer_opt::<_, notify::RecommendedWatcher, NoCache>(
            Duration::from_millis(DEBOUNCE_MS),
            None,
            move |res: DebounceEventResult| match res {
                Ok(events) => {
                    let change = compute_change(&cb_folder, &events);
                    if !change.is_empty() {
                        on_change(change);
                    }
                }
                Err(errs) => {
                    for e in &errs {
                        eprintln!("lumen: watching {} failed: {e}", cb_folder.display());
                    }
                    // Whatever went wrong, the listing may be stale now.
                    on_change(FolderChange::rescan());
                }
            },
            NoCache,
            notify::Config::default(),
        )
        .map_err(|e| MediaError::Io(e.to_string()))?;
        debouncer
            .watch(&folder, RecursiveMode::NonRecursive)
            .map_err(|e| MediaError::Io(e.to_string()))?;
        Ok(FolderWatcher { _debouncer: Box::new(debouncer) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Instant;

    fn watch(dir: &Path) -> (FolderWatcher, Receiver<FolderChange>) {
        let (tx, rx) = channel();
        let w = FolderWatcher::start(dir, move |c| {
            let _ = tx.send(c);
        })
        .unwrap();
        (w, rx)
    }

    fn wait_for(rx: &Receiver<FolderChange>, mut done: impl FnMut(&FolderChange) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(c) if done(&c) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    #[test]
    fn create_then_delete_reported() {
        let t = tempfile::tempdir().unwrap();
        let (_w, rx) = watch(t.path());
        let p = t.path().join("a.jpg");
        fs::write(&p, [1u8; 8]).unwrap();
        let expected = p.to_string_lossy().into_owned();
        assert!(wait_for(&rx, |c| c.added.iter().any(|e| e.path == expected && e.name == "a.jpg")));
        fs::remove_file(&p).unwrap();
        assert!(wait_for(&rx, |c| c.removed.contains(&expected)));
    }

    #[test]
    fn burst_is_batched() {
        let t = tempfile::tempdir().unwrap();
        let (_w, rx) = watch(t.path());
        for i in 0..100 {
            fs::write(t.path().join(format!("img{i:03}.png")), [0u8; 4]).unwrap();
        }
        let mut callbacks = 0;
        let mut added = std::collections::HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while added.len() < 100 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            match rx.recv_timeout(left) {
                Ok(c) => {
                    callbacks += 1;
                    added.extend(c.added.into_iter().map(|e| e.path));
                }
                Err(_) => break,
            }
        }
        assert_eq!(added.len(), 100);
        assert!(callbacks <= 5, "callbacks = {callbacks}");
    }

    #[test]
    fn subfolder_creation_sets_folders_changed() {
        let t = tempfile::tempdir().unwrap();
        let (_w, rx) = watch(t.path());
        fs::create_dir(t.path().join("sub")).unwrap();
        assert!(wait_for(&rx, |c| c.folders_changed));
    }

    #[test]
    fn rescan_and_pathless_events_ask_for_a_rescan() {
        use notify::event::Flag;
        use notify::Event;
        let t = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let rescan = DebouncedEvent::new(Event::new(EventKind::Other).set_flag(Flag::Rescan), now);
        let c = compute_change(t.path(), &[rescan]);
        assert!(c.rescan && !c.is_empty());
        let empty = DebouncedEvent::new(Event::new(EventKind::Any), now);
        assert!(compute_change(t.path(), &[empty]).rescan);
        let normal = DebouncedEvent::new(Event::new(EventKind::Any).add_path(t.path().join("a.jpg")), now);
        assert!(!compute_change(t.path(), &[normal]).rescan);
        let v = serde_json::to_value(FolderChange::rescan()).unwrap();
        assert_eq!(v["rescan"], true);
        assert_eq!(v["foldersChanged"], false);
    }

    #[test]
    fn rename_is_a_remove_plus_an_add() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.jpg");
        fs::write(&a, [1u8; 8]).unwrap();
        let (_w, rx) = watch(t.path());
        let b = t.path().join("b.jpg");
        fs::rename(&a, &b).unwrap();
        let (a_s, b_s) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        let mut removed = false;
        let mut added = false;
        assert!(wait_for(&rx, |c| {
            removed |= c.removed.contains(&a_s);
            added |= c.added.iter().any(|e| e.path == b_s);
            removed && added
        }));
    }

    #[test]
    fn txt_files_ignored() {
        let t = tempfile::tempdir().unwrap();
        let (_w, rx) = watch(t.path());
        fs::write(t.path().join("x.txt"), b"hi").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }
}
