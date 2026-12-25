//! The places sidebar: drives, Windows' known folders (Pictures, Videos, ...) and the folders
//! the user pinned. Drive details come from a thread per slow drive with a short timeout, so an
//! offline network share or a sleeping USB disk never holds the list up. Pinned folders are
//! listed only while their folder is there (asked the same way); Settings gets every pin with
//! that answer (`pinned_status`), so one whose disk is away can still be unpinned. Clearing the
//! recent folders is here too.

use crate::commands::{blocking, lock, AppState};
use crate::db::Db;
use crate::error::MediaError;
use serde::Serialize;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// How long a removable or network drive may take to tell its name and size.
const SLOW_DRIVE_WAIT: Duration = Duration::from_millis(300);
/// The same for a fixed drive (a disk that has to spin up first).
const FIXED_DRIVE_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drive {
    /// `C:\`
    pub path: String,
    /// The volume label; empty when it has none or did not answer in time.
    pub label: String,
    /// "fixed", "removable", "network", "optical" or "other".
    pub kind: &'static str,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub path: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Places {
    pub pinned: Vec<Place>,
    pub known: Vec<Place>,
    pub drives: Vec<Drive>,
}

/// A pinned folder and whether its folder is there now (Settings lists the ones that are not).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinStatus {
    pub path: String,
    pub label: String,
    pub available: bool,
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// The drive letters in use as a bit mask (bit 0 = `A:`). Windows answers from memory.
fn drive_mask() -> u32 {
    unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() }
}

/// `A:\` .. `Z:\` for every drive letter in use.
pub fn drive_roots() -> Vec<String> {
    let mask = drive_mask();
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:\\", (b'A' + i) as char)).collect()
}

fn drive_kind(root: &str) -> &'static str {
    use windows::core::PCWSTR;
    let w = wide(root);
    // DRIVE_REMOVABLE 2, DRIVE_FIXED 3, DRIVE_REMOTE 4, DRIVE_CDROM 5, DRIVE_RAMDISK 6
    match unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(PCWSTR(w.as_ptr())) } {
        2 => "removable",
        3 | 6 => "fixed",
        4 => "network",
        5 => "optical",
        _ => "other",
    }
}

/// A drive's label, free bytes and total bytes.
type DriveDetails = (String, Option<u64>, Option<u64>);

/// Label and space of a drive (may block on slow media).
fn drive_details(root: &str) -> DriveDetails {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW};
    let w = wide(root);
    let mut name = [0u16; 261];
    let label = match unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut name), None, None, None, None) } {
        Ok(()) => String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]),
        // An empty card reader or optical drive: no medium, nothing to say.
        Err(_) => String::new(),
    };
    let (mut free, mut total) = (0u64, 0u64);
    match unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), Some(&mut total), None) } {
        Ok(()) => (label, Some(free), Some(total)),
        Err(_) => (label, None, None),
    }
}

/// Every drive with its label and space. Fixed drives answer at once; each other drive gets
/// its own thread and `SLOW_DRIVE_WAIT` (a drive that does not answer is listed without details).
pub fn list_drives() -> Vec<Drive> {
    let roots = drive_roots();
    let pending: Vec<(String, &'static str, Option<mpsc::Receiver<DriveDetails>>)> = roots
        .into_iter()
        .map(|root| {
            let kind = drive_kind(&root);
            let (tx, rx) = mpsc::channel();
            let r = root.clone();
            let spawned = std::thread::Builder::new().name("drive-info".into()).spawn(move || {
                // The receiver may have given up waiting; then nobody needs the answer.
                let _ = tx.send(drive_details(&r));
            });
            match spawned {
                Ok(_) => (root, kind, Some(rx)),
                Err(e) => {
                    eprintln!("lumen: could not ask drive {root} for its details: {e}");
                    (root, kind, None)
                }
            }
        })
        .collect();
    pending
        .into_iter()
        .map(|(path, kind, rx)| {
            let wait = if kind == "fixed" { FIXED_DRIVE_WAIT } else { SLOW_DRIVE_WAIT };
            let (label, free_bytes, total_bytes) = rx.and_then(|rx| rx.recv_timeout(wait).ok()).unwrap_or_default();
            Drive { path, label, kind, free_bytes, total_bytes }
        })
        .collect()
}

/// Pictures, Videos, Music, Downloads and Desktop (the ones that exist).
pub fn known_folders() -> Vec<Place> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let wanted = [
        (FOLDERID_Pictures, "Pictures"),
        (FOLDERID_Videos, "Videos"),
        (FOLDERID_Music, "Music"),
        (FOLDERID_Downloads, "Downloads"),
        (FOLDERID_Desktop, "Desktop"),
    ];
    let mut out = Vec::new();
    for (id, label) in wanted {
        match unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) } {
            Ok(p) => {
                let path = unsafe { p.to_string() };
                unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
                match path {
                    Ok(path) if Path::new(&path).is_dir() => out.push(Place { path, label: label.to_string() }),
                    Ok(_) => {}
                    Err(e) => eprintln!("lumen: the {label} folder's path is unreadable: {e}"),
                }
            }
            Err(e) => eprintln!("lumen: no {label} folder: {e}"),
        }
    }
    out
}

/// `C:\` for a path on a drive letter; None for a network path (`\\server\share`).
fn drive_root(path: &str) -> Option<String> {
    let b = path.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then(|| format!("{}:\\", b[0].to_ascii_uppercase() as char))
}

/// Which of `paths` are folders that are there now, in the same order. A folder on a drive letter
/// that is not in use is not there; every other one is asked on its own thread and gets the wait
/// of its drive, so an unplugged disk or an offline share never holds the list up.
pub fn available(paths: &[String]) -> Vec<bool> {
    let roots = drive_roots();
    let wait_for = |path: &str| match drive_root(path) {
        Some(root) if !roots.contains(&root) => None,
        Some(root) if drive_kind(&root) == "fixed" => Some(FIXED_DRIVE_WAIT),
        _ => Some(SLOW_DRIVE_WAIT),
    };
    available_by(paths, wait_for, |path| Path::new(path).is_dir())
}

/// `available` with the wait per path (None: not asked, not there) and the question itself given.
/// All waits run from the same start, so the whole answer takes no longer than the longest one.
fn available_by(paths: &[String], wait_for: impl Fn(&str) -> Option<Duration>, probe: fn(&str) -> bool) -> Vec<bool> {
    let start = Instant::now();
    let pending: Vec<Option<(mpsc::Receiver<bool>, Duration)>> = paths
        .iter()
        .map(|path| {
            let wait = wait_for(path)?;
            let (tx, rx) = mpsc::channel();
            let p = path.clone();
            let spawned = std::thread::Builder::new().name("pin-probe".into()).spawn(move || {
                // The receiver may have given up waiting; then nobody needs the answer.
                let _ = tx.send(probe(&p));
            });
            match spawned {
                Ok(_) => Some((rx, wait)),
                Err(e) => {
                    eprintln!("lumen: could not ask whether {path} is there: {e}");
                    None
                }
            }
        })
        .collect();
    pending
        .into_iter()
        .map(|asked| asked.is_some_and(|(rx, wait)| rx.recv_timeout(wait.saturating_sub(start.elapsed())).unwrap_or(false)))
        .collect()
}

/// The pinned folders that are there now, in their order.
fn shown(pins: Vec<Place>) -> Vec<Place> {
    let paths: Vec<String> = pins.iter().map(|p| p.path.clone()).collect();
    let there = available(&paths);
    pins.into_iter().zip(there).filter(|(_, there)| *there).map(|(pin, _)| pin).collect()
}

/// Every pinned folder, in order, with whether it is there now: `ask` answers for all the paths
/// at once (`available`). The pins are read first and the database is let go before the asking,
/// so a disk that takes its time never holds the database.
fn pinned_status_by(db: &std::sync::Mutex<Db>, ask: impl FnOnce(&[String]) -> Vec<bool>) -> Result<Vec<PinStatus>, MediaError> {
    let pins = lock(db).pinned_folders()?;
    let paths: Vec<String> = pins.iter().map(|p| p.path.clone()).collect();
    let there = ask(&paths);
    Ok(pins.into_iter().zip(there).map(|(pin, available)| PinStatus { path: pin.path, label: pin.label, available }).collect())
}

pub fn pinned_status_impl(db: &std::sync::Mutex<Db>) -> Result<Vec<PinStatus>, MediaError> {
    pinned_status_by(db, available)
}

/// The last part of a path, or the path itself for a drive root.
fn label_of(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

impl Db {
    pub fn pinned_folders(&self) -> Result<Vec<Place>, MediaError> {
        let mut stmt = self.conn.prepare("SELECT path, label FROM pinned ORDER BY pos, rowid")?;
        let rows = stmt.query_map([], |r| Ok(Place { path: r.get(0)?, label: r.get(1)? }))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Adds `path` at the end (a folder already pinned stays where it is).
    pub fn pin_folder(&self, path: &str) -> Result<(), MediaError> {
        let path = crate::launch::display(Path::new(&path.replace('/', "\\")));
        if self.pinned_folders()?.iter().any(|p| p.path.eq_ignore_ascii_case(&path)) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO pinned (path, label, pos) VALUES (?1, ?2, (SELECT COALESCE(MAX(pos), -1) + 1 FROM pinned))",
            rusqlite::params![path, label_of(&path)],
        )?;
        Ok(())
    }

    pub fn unpin_folder(&self, path: &str) -> Result<(), MediaError> {
        let path = crate::launch::display(Path::new(&path.replace('/', "\\")));
        self.conn.execute("DELETE FROM pinned WHERE path = ?1 COLLATE NOCASE", [path])?;
        Ok(())
    }

    /// Moves a pinned folder one place up (`-1`) or down (`1`) among the pins that are listed:
    /// it passes the next pin that is not `hidden` and every hidden one before that.
    pub fn move_pin(&self, path: &str, by: i32, hidden: &dyn Fn(&str) -> bool) -> Result<(), MediaError> {
        let mut list = self.pinned_folders()?;
        let Some(i) = list.iter().position(|p| p.path.eq_ignore_ascii_case(path)) else { return Ok(()) };
        let listed = |k: &usize| !hidden(&list[*k].path);
        let to = if by < 0 { (0..i).rev().find(listed) } else { (i + 1..list.len()).find(listed) };
        let Some(j) = to else { return Ok(()) };
        let item = list.remove(i);
        list.insert(j, item);
        let tx = self.conn.unchecked_transaction()?;
        for (pos, p) in list.iter().enumerate() {
            tx.execute("UPDATE pinned SET pos = ?1 WHERE path = ?2", rusqlite::params![pos as i64, p.path])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Empties the recent folders (saved views stay until the prune, as for `forget_recent`).
    /// Returns how many there were.
    pub fn clear_recent(&self) -> Result<usize, MediaError> {
        Ok(self.conn.execute("DELETE FROM recent_folders", [])?)
    }
}

pub fn places_impl(db: &std::sync::Mutex<Db>) -> Result<Places, MediaError> {
    // The lock is let go before the folders are asked for.
    let pinned = lock(db).pinned_folders()?;
    Ok(Places { pinned: shown(pinned), known: known_folders(), drives: list_drives() })
}

/// The drive letters in use as a bit mask. The sidebar compares it every few seconds to notice
/// a drive that came or went, and only then asks for the places again.
#[tauri::command]
pub fn drive_letters() -> u32 {
    drive_mask()
}

#[tauri::command]
pub async fn places(app: AppHandle) -> Result<Places, MediaError> {
    blocking(&app, |_, st: &AppState| places_impl(&st.db)).await
}

#[tauri::command]
pub async fn pin_folder(app: AppHandle, path: String) -> Result<Vec<Place>, MediaError> {
    blocking(&app, move |_, st: &AppState| {
        let pinned = {
            let db = lock(&st.db);
            db.pin_folder(&path)?;
            db.pinned_folders()?
        };
        Ok(shown(pinned))
    })
    .await
}

#[tauri::command]
pub async fn unpin_folder(app: AppHandle, path: String) -> Result<Vec<Place>, MediaError> {
    blocking(&app, move |_, st: &AppState| {
        let pinned = {
            let db = lock(&st.db);
            db.unpin_folder(&path)?;
            db.pinned_folders()?
        };
        Ok(shown(pinned))
    })
    .await
}

#[tauri::command]
pub async fn move_pin(app: AppHandle, path: String, by: i32) -> Result<Vec<Place>, MediaError> {
    blocking(&app, move |_, st: &AppState| {
        // Asked before the lock is taken: an unplugged disk must not hold the database.
        let before = lock(&st.db).pinned_folders()?;
        let listed: Vec<String> = shown(before).into_iter().map(|p| p.path).collect();
        let hidden = |p: &str| !listed.iter().any(|l| l.eq_ignore_ascii_case(p));
        let db = lock(&st.db);
        db.move_pin(&path, by, &hidden)?;
        Ok(db.pinned_folders()?.into_iter().filter(|p| !hidden(&p.path)).collect())
    })
    .await
}

/// Every pinned folder with whether it is there now, for Settings.
#[tauri::command]
pub async fn pinned_status(app: AppHandle) -> Result<Vec<PinStatus>, MediaError> {
    blocking(&app, |_, st: &AppState| pinned_status_impl(&st.db)).await
}

/// Empties the recent folders (sidebar, start screen, palette) and the taskbar jump list with
/// them. Returns how many folders were forgotten.
#[tauri::command]
pub async fn clear_recent_folders(app: AppHandle) -> Result<usize, MediaError> {
    blocking(&app, |app, st: &AppState| {
        let cleared = lock(&st.db).clear_recent()?;
        crate::jumplist::schedule_rebuild(app);
        Ok(cleared)
    })
    .await
}

/// Folders inside `prefix` that complete what was typed in the address bar (at most 50).
#[tauri::command]
pub async fn complete_folder(app: AppHandle, prefix: String) -> Result<Vec<String>, MediaError> {
    blocking(&app, move |_, _| Ok(crate::launch::complete_folder(&prefix, 50))).await
}

/// What a typed address means: a folder, or a file in a folder; None when nothing is there.
#[tauri::command]
pub async fn resolve_location(app: AppHandle, text: String) -> Result<Option<crate::launch::LaunchTarget>, MediaError> {
    blocking(&app, move |_, st: &AppState| {
        let target = crate::launch::resolve_location(&text);
        if let Some(crate::launch::LaunchTarget::File { file, .. }) = &target {
            // The file is selected once its folder is open; until then the viewer may ask for it.
            st.allow.allow_file(std::path::PathBuf::from(file));
        }
        Ok(target)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_drive_is_listed_with_details() {
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let root = format!("{system}\\");
        assert!(drive_roots().contains(&root));
        let drives = list_drives();
        let c = drives.iter().find(|d| d.path == root).unwrap();
        assert_eq!(c.kind, "fixed");
        assert!(c.total_bytes.unwrap() > 0);
        assert!(c.free_bytes.unwrap() <= c.total_bytes.unwrap());
    }

    #[test]
    fn known_folders_exist() {
        let known = known_folders();
        assert!(known.iter().any(|p| p.label == "Desktop" || p.label == "Pictures"), "{known:?}");
        assert!(known.iter().all(|p| Path::new(&p.path).is_dir()));
    }

    #[test]
    fn pins_keep_their_order_and_never_repeat() {
        let db = Db::open_in_memory().unwrap();
        db.pin_folder("C:\\Photos\\Trip").unwrap();
        db.pin_folder("D:/Work/").unwrap();
        db.pin_folder("c:\\photos\\trip").unwrap(); // already pinned
        db.pin_folder("E:\\").unwrap();
        let names = |db: &Db| db.pinned_folders().unwrap().into_iter().map(|p| (p.path, p.label)).collect::<Vec<_>>();
        assert_eq!(
            names(&db),
            [
                ("C:\\Photos\\Trip".to_string(), "Trip".to_string()),
                ("D:\\Work".to_string(), "Work".to_string()),
                ("E:\\".to_string(), "E:\\".to_string()),
            ]
        );
        db.move_pin("E:\\", -1, &|_| false).unwrap();
        db.move_pin("C:\\Photos\\Trip", -1, &|_| false).unwrap(); // already first
        assert_eq!(names(&db).iter().map(|p| p.1.as_str()).collect::<Vec<_>>(), ["Trip", "E:\\", "Work"]);
        db.unpin_folder("c:/photos/trip").unwrap();
        assert_eq!(names(&db).len(), 2);
    }

    #[test]
    fn a_pin_moves_past_pins_that_are_not_listed() {
        let db = Db::open_in_memory().unwrap();
        for p in ["C:\\A", "X:\\Gone1", "X:\\Gone2", "C:\\B", "C:\\C"] {
            db.pin_folder(p).unwrap();
        }
        let gone = |p: &str| p.starts_with("X:");
        let order = |db: &Db| db.pinned_folders().unwrap().into_iter().map(|p| p.label).collect::<Vec<_>>();
        // One step down takes A past both hidden pins and B, the next one listed.
        db.move_pin("C:\\A", 1, &gone).unwrap();
        assert_eq!(order(&db), ["Gone1", "Gone2", "B", "A", "C"]);
        // And one step up takes it back above B; the hidden ones keep their order.
        db.move_pin("c:\\a", -1, &gone).unwrap();
        assert_eq!(order(&db), ["Gone1", "Gone2", "A", "B", "C"]);
        // The first and the last listed pin stay where they are.
        db.move_pin("C:\\A", -1, &gone).unwrap();
        db.move_pin("C:\\C", 1, &gone).unwrap();
        assert_eq!(order(&db), ["Gone1", "Gone2", "A", "B", "C"]);
    }

    #[test]
    fn only_folders_that_are_there_are_available() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let mut paths = vec![text(dir.path()), text(&dir.path().join("missing")), text(&file)];
        let mut want = vec![true, false, false];
        // A drive letter nobody uses (an unplugged disk): not there, and not even asked.
        if let Some(free) = (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).find(|r| !drive_roots().contains(r)) {
            paths.push(format!("{free}Film"));
            want.push(false);
        }
        assert_eq!(available(&paths), want);
        assert_eq!(drive_root("d:\\Film"), Some("D:\\".to_string()));
        assert_eq!(drive_root("\\\\nas\\film"), None);
    }

    #[test]
    fn a_folder_that_does_not_answer_is_left_out_without_holding_the_rest_up() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        fn probe(path: &str) -> bool {
            ASKED.fetch_add(1, Ordering::SeqCst);
            if path.starts_with("slow") {
                std::thread::sleep(Duration::from_secs(3));
            }
            true
        }
        let paths: Vec<String> = ["quick1", "slow1", "never", "slow2", "quick2"].iter().map(|s| s.to_string()).collect();
        let start = Instant::now();
        let there = available_by(&paths, |p| (p != "never").then_some(Duration::from_millis(150)), probe);
        // Two slow folders share one wait, and the quick ones keep their places.
        assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
        assert_eq!(there, [true, false, false, false, true]);
        assert_eq!(ASKED.load(Ordering::SeqCst), 4, "a path without a wait is never asked");
    }

    #[test]
    fn every_pin_is_reported_with_whether_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().to_string_lossy().into_owned();
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        let db = std::sync::Mutex::new(Db::open_in_memory().unwrap());
        {
            let db = lock(&db);
            db.pin_folder(&missing).unwrap();
            db.pin_folder(&here).unwrap();
            // A drive letter nobody uses (an unplugged disk).
            if let Some(free) = (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).find(|r| !drive_roots().contains(r)) {
                db.pin_folder(&format!("{free}Film")).unwrap();
            }
        }
        let pins = pinned_status_impl(&db).unwrap();
        // In the pins' own order, the ones that are not there included.
        assert_eq!(pins[0], PinStatus { path: missing, label: "missing".into(), available: false });
        assert_eq!((pins[1].path.as_str(), pins[1].available), (here.as_str(), true));
        if let Some(gone) = pins.get(2) {
            assert_eq!((gone.label.as_str(), gone.available), ("Film", false));
        }
        // Unpinning one that is not there needs nothing from its disk.
        lock(&db).unpin_folder(&pins[0].path).unwrap();
        assert!(pinned_status_impl(&db).unwrap().iter().all(|p| p.label != "missing"));
    }

    #[test]
    fn the_database_is_free_while_the_pinned_folders_are_asked() {
        let db = std::sync::Mutex::new(Db::open_in_memory().unwrap());
        lock(&db).pin_folder("X:\\Film").unwrap();
        lock(&db).pin_folder("C:\\Photos").unwrap();
        let pins = pinned_status_by(&db, |paths| {
            assert!(db.try_lock().is_ok(), "a slow disk would hold every other command up");
            paths.iter().map(|p| p.starts_with("C:")).collect()
        })
        .unwrap();
        assert_eq!(pins.iter().map(|p| (p.label.as_str(), p.available)).collect::<Vec<_>>(), [("Film", false), ("Photos", true)]);
    }

    #[test]
    fn clearing_the_recent_folders_leaves_none_and_keeps_the_pins() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.clear_recent().unwrap(), 0);
        for f in ["C:\\Photos\\Ferie", "D:\\Other", "C:\\Ærø"] {
            db.touch_recent(f).unwrap();
        }
        db.pin_folder("D:\\Other").unwrap();
        assert_eq!(db.clear_recent().unwrap(), 3);
        assert!(db.recent_folders(10).unwrap().is_empty());
        assert_eq!(db.last_folder().unwrap(), None);
        assert_eq!(db.pinned_folders().unwrap().len(), 1);
        // A folder opened again afterwards is recent again.
        db.touch_recent("D:\\Other").unwrap();
        assert_eq!(db.recent_folders(10).unwrap(), ["D:\\Other"]);
    }

    #[test]
    fn places_serialize_camel_case() {
        let v = serde_json::to_value(Drive { path: "C:\\".into(), label: "OS".into(), kind: "fixed", free_bytes: Some(1), total_bytes: Some(2) }).unwrap();
        assert_eq!(v["freeBytes"], 1);
        assert_eq!(v["kind"], "fixed");
        let pin = serde_json::to_value(PinStatus { path: "X:\\Film".into(), label: "Film".into(), available: false }).unwrap();
        assert_eq!(pin, serde_json::json!({ "path": "X:\\Film", "label": "Film", "available": false }));
    }
}
