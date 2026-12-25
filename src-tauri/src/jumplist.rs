//! Taskbar jump list: "Recent folders" in the right-click menu of Lumen's taskbar button and Start
//! entry. An entry runs `lumen.exe "<folder>"`, which the single-instance plugin forwards to the
//! running window (or which starts Lumen on that folder).

use crate::commands::{lock, AppState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use windows::core::{Interface, HSTRING};
use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PSCoerceToCanonicalValue};
use windows::Win32::UI::Shell::{SetCurrentProcessExplicitAppUserModelID, DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink};

/// The installer's shortcuts carry this AppUserModelID (the bundle identifier); the process
/// takes the same one so the window, the pinned button and this jump list are one taskbar entry.
pub const APP_USER_MODEL_ID: &str = "com.lumen.viewer";

/// Must run before any window exists.
pub fn set_app_id() {
    // SAFETY: plain Win32 call with a valid wide string.
    if let Err(e) = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_USER_MODEL_ID)) } {
        eprintln!("lumen: could not set the taskbar app id: {e}");
    }
}

/// Folders listed (Windows may show fewer, as the user's Start settings allow).
pub const JUMP_FOLDERS: usize = 10;
const CATEGORY: &str = "Recent folders";
/// Opening several folders quickly rebuilds the list once.
const DEBOUNCE: Duration = Duration::from_millis(1500);

/// One command-line argument that `CommandLineToArgvW` (and Rust's args) read back unchanged:
/// quoted, with backslashes before a quote (or the closing quote) doubled.
pub(crate) fn quote_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for ch in s.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
                continue;
            }
            _ => {}
        }
        if ch != '\\' {
            out.extend(std::iter::repeat_n('\\', slashes));
            slashes = 0;
            out.push(ch);
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// The entry's title: the folder's name, or the drive ("C:") for a root.
pub(crate) fn folder_title(path: &str) -> String {
    let p = std::path::Path::new(path);
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => path.trim_end_matches('\\').to_string(),
    }
}

fn link_for(exe: &HSTRING, folder: &str) -> windows::core::Result<IShellLinkW> {
    // SAFETY: COM calls on objects this thread created (the thread is initialised for COM).
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(exe)?;
        link.SetArguments(&HSTRING::from(quote_arg(folder)))?;
        link.SetIconLocation(exe, 0)?;
        link.SetDescription(&HSTRING::from(folder))?;
        let store: IPropertyStore = link.cast()?;
        let mut title = PROPVARIANT::from(folder_title(folder).as_str());
        PSCoerceToCanonicalValue(&PKEY_Title, &mut title)?;
        let set = store.SetValue(&PKEY_Title, &title).and_then(|_| store.Commit());
        PropVariantClear(&mut title)?;
        set?;
        Ok(link)
    }
}

/// The arguments of the entries the user removed from the list (they must not come back).
fn removed_args(removed: &IObjectArray) -> windows::core::Result<Vec<String>> {
    let mut out = Vec::new();
    // SAFETY: reading items of a COM array this thread got from the destination list.
    unsafe {
        for i in 0..removed.GetCount()? {
            let Ok(link) = removed.GetAt::<IShellLinkW>(i) else { continue };
            let mut buf = [0u16; 1024];
            link.GetArguments(&mut buf)?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            out.push(String::from_utf16_lossy(&buf[..len]));
        }
    }
    Ok(out)
}

/// The folders of `folders` whose entries the user removed (`removed` holds their arguments).
pub(crate) fn removed_folders(folders: &[String], removed: &[String]) -> Vec<String> {
    folders.iter().filter(|f| removed.iter().any(|r| r.eq_ignore_ascii_case(&quote_arg(f)))).cloned().collect()
}

/// Replaces the jump list's "Recent folders" with the newest `JUMP_FOLDERS` of `folders` (newest
/// first), leaving out the entries the user removed since the last build. Returns those removed
/// folders: Windows reports a removal only once, so the caller must drop them from the recent
/// list or they come back. `folders` should hold every recent folder, not just the ones listed:
/// an entry removed from the list may since have been pushed out of the newest ten.
pub fn rebuild(folders: &[String]) -> windows::core::Result<Vec<String>> {
    let exe = std::env::current_exe().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;
    let exe = HSTRING::from(exe.as_os_str());
    // SAFETY: COM is initialised on this thread for the duration of the calls and released after.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
            let mut slots = 0u32;
            let removed: IObjectArray = list.BeginList(&mut slots)?;
            let removed = removed_folders(folders, &removed_args(&removed)?);
            let items: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
            let mut added = 0usize;
            for folder in folders {
                if added >= JUMP_FOLDERS || added >= slots as usize {
                    break;
                }
                if removed.contains(folder) {
                    continue;
                }
                items.AddObject(&link_for(&exe, folder)?)?;
                added += 1;
            }
            if added > 0 {
                list.AppendCategory(&HSTRING::from(CATEGORY), &items.cast::<IObjectArray>()?)?;
            }
            list.CommitList()?;
            Ok(removed)
        })();
        CoUninitialize();
        result
    }
}

/// Entries removed from the jump list leave the recent folders too (start screen and palette
/// alike, as removing one there does), so the next build does not add them back.
pub(crate) fn forget_removed(db: &crate::db::Db, removed: &[String]) {
    for folder in removed {
        if let Err(e) = db.forget_recent(folder) {
            eprintln!("lumen: could not forget {folder}, removed from the jump list: {e}");
        }
    }
}

/// One rebuild: `build` (`rebuild`) gets every recent folder, newest first, and the entries it
/// reports as removed leave the recent folders. Every one, not just the ten that are listed: an
/// entry the user removed may since have been pushed out of the list by newer folders, and would
/// come back once some of those are removed in Lumen. The database is not held while the list is
/// written.
fn rebuild_from(db: &std::sync::Mutex<crate::db::Db>, build: impl FnOnce(&[String]) -> windows::core::Result<Vec<String>>) {
    let folders = lock(db).recent_folders(crate::db::RECENT_KEEP);
    match folders {
        Ok(folders) => match build(&folders) {
            Ok(removed) => forget_removed(&lock(db), &removed),
            Err(e) => eprintln!("lumen: could not update the taskbar jump list: {e}"),
        },
        Err(e) => eprintln!("lumen: could not read recent folders for the jump list: {e}"),
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Rebuilds the list from the recent folders in the background, once things have settled.
pub fn schedule_rebuild(app: &AppHandle) {
    let mine = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("jump-list".into()).spawn(move || {
        std::thread::sleep(DEBOUNCE);
        if GENERATION.load(Ordering::SeqCst) != mine {
            return; // a newer request will do it
        }
        let Some(st) = app.try_state::<AppState>() else { return };
        rebuild_from(&st.db, rebuild);
    });
    if let Err(e) = spawned {
        eprintln!("lumen: could not start the jump list update: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_command_line() {
        assert_eq!(quote_arg(r"C:\Photos\Ferie 2026"), r#""C:\Photos\Ferie 2026""#);
        // A trailing backslash would escape the closing quote: it is doubled.
        assert_eq!(quote_arg(r"C:\"), r#""C:\\""#);
        assert_eq!(quote_arg(r"\\nas\share"), r#""\\nas\share""#);
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn app_id_is_the_bundle_identifier() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"].as_str(), Some(APP_USER_MODEL_ID));
    }

    #[test]
    fn titles_name_the_folder() {
        assert_eq!(folder_title(r"C:\Photos\Ferie"), "Ferie");
        assert_eq!(folder_title(r"C:\"), "C:");
    }

    #[test]
    fn removed_entries_are_matched_to_their_folders() {
        let folders = vec![r"C:\Photos\Ferie".to_string(), r"C:\".to_string(), r"D:\Other".to_string()];
        let removed = vec![quote_arg(r"c:\photos\ferie"), quote_arg(r"C:\"), quote_arg(r"E:\Gone")];
        assert_eq!(removed_folders(&folders, &removed), vec![r"C:\Photos\Ferie".to_string(), r"C:\".to_string()]);
    }

    #[test]
    fn removed_entries_stay_removed_on_the_next_build() {
        let db = crate::db::Db::open_in_memory().unwrap();
        for f in [r"C:\Old", r"C:\Photos\Ferie", r"D:\Other"] {
            db.touch_recent(f).unwrap();
        }
        // First build: Windows reports "Ferie" as removed once.
        let folders = db.recent_folders(JUMP_FOLDERS).unwrap();
        forget_removed(&db, &removed_folders(&folders, &[quote_arg(r"C:\Photos\Ferie")]));
        // Second build: Windows reports nothing, and "Ferie" is not offered again.
        assert_eq!(db.recent_folders(JUMP_FOLDERS).unwrap(), vec![r"D:\Other".to_string(), r"C:\Old".to_string()]);
    }

    #[test]
    fn an_entry_removed_after_newer_folders_pushed_it_out_stays_removed() {
        let db = std::sync::Mutex::new(crate::db::Db::open_in_memory().unwrap());
        lock(&db).touch_recent(r"C:\Photos\Ferie").unwrap();
        for i in 0..JUMP_FOLDERS {
            lock(&db).touch_recent(&format!(r"C:\New{i}")).unwrap();
        }
        // "Ferie" was removed from the jump list while it was listed; now it is the eleventh.
        rebuild_from(&db, |folders| {
            assert!(db.try_lock().is_ok(), "the database is free while the list is written");
            Ok(removed_folders(folders, &[quote_arg(r"C:\Photos\Ferie")]))
        });
        // Removing newer folders in Lumen does not bring it back among the newest.
        for i in 0..3 {
            lock(&db).forget_recent(&format!(r"C:\New{i}")).unwrap();
        }
        let newest = lock(&db).recent_folders(JUMP_FOLDERS).unwrap();
        assert_eq!(newest.len(), JUMP_FOLDERS - 3);
        assert!(!newest.contains(&r"C:\Photos\Ferie".to_string()));
    }

    #[test]
    fn a_cleared_recent_list_gives_an_empty_jump_list() {
        let db = std::sync::Mutex::new(crate::db::Db::open_in_memory().unwrap());
        for f in [r"C:\Old", r"D:\Other"] {
            lock(&db).touch_recent(f).unwrap();
        }
        lock(&db).clear_recent().unwrap();
        let mut built = None;
        rebuild_from(&db, |folders| {
            built = Some(folders.to_vec());
            Ok(Vec::new())
        });
        assert_eq!(built, Some(Vec::new()));
    }

    /// Writes the real taskbar jump list of the test binary; run by hand.
    #[test]
    #[ignore]
    fn rebuild_writes_a_jump_list() {
        assert!(rebuild(&[r"C:\Windows".to_string(), r"C:\".to_string()]).unwrap().is_empty());
        rebuild(&[]).unwrap();
    }
}
