//! Places for the start screen: Windows' known folders, drives and the recent folders with their
//! existence checked here (never in the web layer). The sidebar's places are in places.rs.

use crate::error::MediaError;
use serde::Serialize;
use std::path::{Component, Path, PathBuf, Prefix};
use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE};
use windows::Win32::UI::Shell::{
    SHGetKnownFolderPath, FOLDERID_CameraRoll, FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos, KF_FLAG_DEFAULT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaceKind {
    Pictures,
    Camera,
    Videos,
    Music,
    Downloads,
    Desktop,
    Drive,
    Network,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub label: String,
    pub path: String,
    pub kind: PlaceKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentFolder {
    pub path: String,
    /// Last segment ("Ferie"), or the drive ("C:") for a root.
    pub name: String,
    /// The folder it is in, or `None` for a drive root.
    pub parent: Option<String>,
    /// `None` when not checked: on network drives a check can hang for seconds.
    pub exists: Option<bool>,
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: the returned string is owned by us and freed with CoTaskMemFree.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as *const _));
        s.ok().map(PathBuf::from)
    }
}

fn drive_type(root: &str) -> u32 {
    // SAFETY: plain query with a valid string.
    unsafe { GetDriveTypeW(&HSTRING::from(root)) }
}

/// The volume in `root`: `None` when there is no medium (an empty card-reader slot or optical
/// drive answers at once), else its label (`Some(None)` for an unnamed one).
fn volume(root: &str) -> Option<Option<String>> {
    let mut name = [0u16; 261];
    // SAFETY: valid buffer for the label; the rest is not asked for.
    unsafe { GetVolumeInformationW(&HSTRING::from(root), Some(&mut name), None, None, None, None) }.ok()?;
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let s = String::from_utf16_lossy(&name[..len]);
    Some((!s.trim().is_empty()).then_some(s))
}

/// Whether a drive of `drive_type` is listed, and its kind and label. Removable and optical
/// drives are listed only with a medium in them; a network volume is never queried (a dropped
/// connection can hang the query).
pub(crate) fn drive_place(drive_type: u32, volume: impl FnOnce() -> Option<Option<String>>) -> Option<(PlaceKind, Option<String>)> {
    match drive_type {
        DRIVE_FIXED => Some((PlaceKind::Drive, volume().flatten())),
        DRIVE_REMOVABLE | DRIVE_CDROM => volume().map(|label| (PlaceKind::Drive, label)),
        DRIVE_REMOTE => Some((PlaceKind::Network, None)),
        _ => None,
    }
}

/// Whether `path` is on a network share or mapped network drive.
pub fn is_remote(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => drive_type(&format!("{}:\\", d as char)) == DRIVE_REMOTE,
            _ => false,
        },
        _ => false,
    }
}

/// Label for a drive row: "Local Disk (C:)" style, or "Network (Z:)".
pub(crate) fn drive_label(letter: char, label: Option<&str>, remote: bool) -> String {
    match (label, remote) {
        (Some(l), _) => format!("{l} ({letter}:)"),
        (None, true) => format!("Network ({letter}:)"),
        (None, false) => format!("Drive ({letter}:)"),
    }
}

/// Known folders that exist, then every drive with media (fixed, removable, network; empty
/// optical drives are left out).
pub fn start_places_impl() -> Vec<Place> {
    let mut out = Vec::new();
    let known = [
        (&FOLDERID_Pictures, "Pictures", PlaceKind::Pictures),
        (&FOLDERID_CameraRoll, "Camera Roll", PlaceKind::Camera),
        (&FOLDERID_Videos, "Videos", PlaceKind::Videos),
        (&FOLDERID_Music, "Music", PlaceKind::Music),
        (&FOLDERID_Downloads, "Downloads", PlaceKind::Downloads),
        (&FOLDERID_Desktop, "Desktop", PlaceKind::Desktop),
    ];
    for (id, label, kind) in known {
        if let Some(p) = known_folder(id).filter(|p| p.is_dir()) {
            let path = crate::launch::display(&p);
            if !out.iter().any(|o: &Place| o.path.eq_ignore_ascii_case(&path)) {
                out.push(Place { label: label.into(), path, kind });
            }
        }
    }
    // SAFETY: plain query.
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let Some((kind, label)) = drive_place(drive_type(&root), || volume(&root)) else { continue };
        out.push(Place { label: drive_label(letter, label.as_deref(), kind == PlaceKind::Network), path: root, kind });
    }
    out
}

/// Name and parent for a recent-folder row.
pub(crate) fn split_recent(path: &str) -> (String, Option<String>) {
    let p = Path::new(path);
    match (p.file_name(), p.parent()) {
        (Some(name), Some(parent)) => (name.to_string_lossy().into_owned(), Some(crate::launch::display(parent))),
        _ => (path.trim_end_matches('\\').to_string(), None),
    }
}

pub fn recent_info(paths: Vec<String>) -> Vec<RecentFolder> {
    paths
        .into_iter()
        .map(|path| {
            let (name, parent) = split_recent(&path);
            let p = Path::new(&path);
            let exists = if is_remote(p) { None } else { Some(p.is_dir()) };
            RecentFolder { path, name, parent, exists }
        })
        .collect()
}

#[tauri::command]
pub async fn start_places() -> Result<Vec<Place>, MediaError> {
    tauri::async_runtime::spawn_blocking(start_places_impl)
        .await
        .map_err(|e| MediaError::Io(format!("background task failed: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_rows_split_name_and_parent() {
        assert_eq!(split_recent(r"C:\Photos\Ferie 2026"), ("Ferie 2026".into(), Some(r"C:\Photos".into())));
        assert_eq!(split_recent(r"C:\Photos"), ("Photos".into(), Some(r"C:\".into())));
        assert_eq!(split_recent(r"C:\"), ("C:".into(), None));
        assert_eq!(split_recent(r"\\nas\share\x"), ("x".into(), Some(r"\\nas\share".into())));
    }

    #[test]
    fn recent_info_checks_existence_locally() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().to_string_lossy().into_owned();
        let gone = dir.path().join("gone").to_string_lossy().into_owned();
        let rows = recent_info(vec![here.clone(), gone.clone()]);
        assert_eq!(rows[0].exists, Some(true));
        assert_eq!(rows[1].exists, Some(false));
        assert_eq!(rows[1].name, "gone");
        assert_eq!(rows[1].parent.as_deref(), Some(here.as_str()));
    }

    #[test]
    fn unc_paths_are_remote_and_not_checked() {
        assert!(is_remote(Path::new(r"\\nas\photos\2026")));
        let rows = recent_info(vec![r"\\nas\photos\2026".into()]);
        assert_eq!(rows[0].exists, None);
    }

    #[test]
    fn drive_labels() {
        assert_eq!(drive_label('C', Some("Windows"), false), "Windows (C:)");
        assert_eq!(drive_label('Z', None, true), "Network (Z:)");
        assert_eq!(drive_label('E', None, false), "Drive (E:)");
    }

    #[test]
    fn empty_slots_are_left_out() {
        let none = || None;
        // Built-in card readers report removable letters with no medium.
        assert_eq!(drive_place(DRIVE_REMOVABLE, none), None);
        assert_eq!(drive_place(DRIVE_CDROM, none), None);
        // A card or stick without a name is still listed.
        assert_eq!(drive_place(DRIVE_REMOVABLE, || Some(None)), Some((PlaceKind::Drive, None)));
        assert_eq!(drive_place(DRIVE_CDROM, || Some(Some("Disc".into()))), Some((PlaceKind::Drive, Some("Disc".into()))));
        assert_eq!(drive_place(DRIVE_FIXED, none), Some((PlaceKind::Drive, None)));
        let never = || -> Option<Option<String>> { panic!("a network volume is not queried") };
        assert_eq!(drive_place(DRIVE_REMOTE, never), Some((PlaceKind::Network, None)));
        assert_eq!(drive_place(0, none), None);
    }

    #[test]
    fn places_include_the_system_drive() {
        let places = start_places_impl();
        assert!(places.iter().any(|p| p.kind == PlaceKind::Drive && p.path == r"C:\"), "{places:?}");
    }
}
