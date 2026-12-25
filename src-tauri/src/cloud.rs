//! Files that only exist in the cloud (OneDrive's "Free up space", iCloud, Dropbox, archived files):
//! listed like any other, but reading one makes Windows download it. Nothing Lumen does on its own
//! (thumbnails, dates, hover previews, neighbours, duplicate search) may do that; opening a file
//! may. Asking for attributes never downloads anything. No Tauri dependency.

use std::os::windows::fs::MetadataExt;
use std::path::Path;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN};

const NOT_HERE: u32 = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0 | FILE_ATTRIBUTE_OFFLINE.0;

/// Whether a file with these attributes has (some of) its contents elsewhere.
pub fn is_online_only(attributes: u32) -> bool {
    attributes & NOT_HERE != 0
}

/// Whether `md` describes a file that would be downloaded if it were read.
pub fn online_only(md: &std::fs::Metadata) -> bool {
    is_online_only(md.file_attributes())
}

/// `online_only` for a path as it is now. False when it can't be looked at: reading it then fails
/// with the real reason.
pub fn path_online_only(path: &Path) -> bool {
    std::fs::metadata(path).map(|md| online_only(&md)).unwrap_or(false)
}

/// Whether even listing this folder would fetch it. (Folders in a synced drive that are merely
/// full of online-only files carry no such mark.)
pub fn folder_online_only(md: &std::fs::Metadata) -> bool {
    md.file_attributes() & (FILE_ATTRIBUTE_RECALL_ON_OPEN.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0
}

/// A cloud drive of its own in a temp folder: real online-only files, and a count of how often
/// Windows asked for their contents.
#[cfg(test)]
pub(crate) mod testing {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{STATUS_SUCCESS, STATUS_UNSUCCESSFUL};
    use windows::Win32::Storage::CloudFilters::*;
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO};

    #[derive(Default)]
    struct Shared {
        files: Mutex<Vec<Vec<u8>>>,
        fetched: Mutex<Vec<usize>>,
    }

    pub struct CloudDrive {
        dir: tempfile::TempDir,
        shared: Box<Shared>,
        key: Option<CF_CONNECTION_KEY>,
    }

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    unsafe extern "system" fn fetch(info: *const CF_CALLBACK_INFO, _: *const CF_CALLBACK_PARAMETERS) {
        let info = &*info;
        let shared = &*(info.CallbackContext as *const Shared);
        let index = std::ptr::read_unaligned(info.FileIdentity as *const usize);
        shared.fetched.lock().unwrap().push(index);
        let bytes = shared.files.lock().unwrap().get(index).cloned();
        let op = CF_OPERATION_INFO {
            StructSize: size_of::<CF_OPERATION_INFO>() as u32,
            Type: CF_OPERATION_TYPE_TRANSFER_DATA,
            ConnectionKey: info.ConnectionKey,
            TransferKey: info.TransferKey,
            RequestKey: info.RequestKey,
            ..Default::default()
        };
        let mut params = CF_OPERATION_PARAMETERS {
            ParamSize: size_of::<CF_OPERATION_PARAMETERS>() as u32,
            Anonymous: CF_OPERATION_PARAMETERS_0 {
                TransferData: CF_OPERATION_PARAMETERS_0_0 {
                    CompletionStatus: if bytes.is_some() { STATUS_SUCCESS } else { STATUS_UNSUCCESSFUL },
                    Buffer: bytes.as_ref().map_or(std::ptr::null(), |b| b.as_ptr() as *const c_void),
                    Offset: 0,
                    Length: info.FileSize,
                    ..Default::default()
                },
            },
        };
        if let Err(e) = CfExecute(&op, &mut params) {
            eprintln!("test cloud drive: answering a fetch failed: {e}");
        }
    }

    impl CloudDrive {
        /// None (with a note) where Windows has no cloud files support to test with.
        pub fn new() -> Option<CloudDrive> {
            let dir = tempfile::tempdir().unwrap();
            let shared = Box::<Shared>::default();
            let path = wide(dir.path());
            let (name, version) = (wide("Lumen test".as_ref()), wide("1".as_ref()));
            let registration = CF_SYNC_REGISTRATION {
                StructSize: size_of::<CF_SYNC_REGISTRATION>() as u32,
                ProviderName: PCWSTR(name.as_ptr()),
                ProviderVersion: PCWSTR(version.as_ptr()),
                ProviderId: GUID::from_u128(0x6c756d65_6e00_4c74_8e00_74657374636c),
                ..Default::default()
            };
            let policies = CF_SYNC_POLICIES {
                StructSize: size_of::<CF_SYNC_POLICIES>() as u32,
                Hydration: CF_HYDRATION_POLICY { Primary: CF_HYDRATION_POLICY_FULL, ..Default::default() },
                Population: CF_POPULATION_POLICY { Primary: CF_POPULATION_POLICY_ALWAYS_FULL, ..Default::default() },
                ..Default::default()
            };
            let callbacks = [
                CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_FETCH_DATA, Callback: Some(fetch) },
                CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_NONE, Callback: None },
            ];
            // SAFETY: every pointer outlives its call; `shared` is boxed and outlives the connection.
            unsafe {
                if let Err(e) = CfRegisterSyncRoot(PCWSTR(path.as_ptr()), &registration, &policies, CF_REGISTER_FLAG_NONE) {
                    eprintln!("skipped: no cloud files here: {e}");
                    return None;
                }
                let mut drive = CloudDrive { dir, shared, key: None };
                let context = &*drive.shared as *const Shared as *const c_void;
                drive.key = Some(CfConnectSyncRoot(PCWSTR(path.as_ptr()), callbacks.as_ptr(), Some(context), CF_CONNECT_FLAG_NONE).unwrap());
                Some(drive)
            }
        }

        pub fn path(&self) -> &Path {
            self.dir.path()
        }

        /// An online-only file `name` (in a subfolder that exists, if it names one).
        pub fn add(&self, name: &str, bytes: Vec<u8>) -> PathBuf {
            let path = self.path().join(name);
            let index = {
                let mut files = self.shared.files.lock().unwrap();
                files.push(bytes.clone());
                files.len() - 1
            };
            let (base, file) = (wide(path.parent().unwrap()), wide(Path::new(path.file_name().unwrap())));
            const WHEN: i64 = 133_500_000_000_000_000;
            let mut info = [CF_PLACEHOLDER_CREATE_INFO {
                RelativeFileName: PCWSTR(file.as_ptr()),
                FsMetadata: CF_FS_METADATA {
                    BasicInfo: FILE_BASIC_INFO { CreationTime: WHEN, LastAccessTime: WHEN, LastWriteTime: WHEN, ChangeTime: WHEN, FileAttributes: FILE_ATTRIBUTE_NORMAL.0 },
                    FileSize: bytes.len() as i64,
                },
                FileIdentity: &index as *const usize as *const c_void,
                FileIdentityLength: size_of::<usize>() as u32,
                Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
                ..Default::default()
            }];
            // SAFETY: the buffers `info` points at live until the call returns.
            unsafe { CfCreatePlaceholders(PCWSTR(base.as_ptr()), &mut info, CF_CREATE_FLAG_NONE, None) }.unwrap();
            info[0].Result.ok().unwrap();
            path
        }

        /// How many times contents were downloaded.
        pub fn downloads(&self) -> usize {
            self.shared.fetched.lock().unwrap().len()
        }
    }

    impl Drop for CloudDrive {
        fn drop(&mut self) {
            let path = wide(self.dir.path());
            // SAFETY: as in `new`.
            unsafe {
                if let Some(key) = self.key.take() {
                    if let Err(e) = CfDisconnectSyncRoot(key) {
                        eprintln!("test cloud drive: {e}");
                    }
                }
                if let Err(e) = CfUnregisterSyncRoot(PCWSTR(path.as_ptr())) {
                    eprintln!("test cloud drive: {e}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::CloudDrive;
    use super::*;
    use crate::error::MediaError;
    use crate::thumbs::{Priority, ThumbCache, ThumbEvent, ThumbQueue};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 90])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn attributes_that_mean_not_downloaded() {
        // What OneDrive puts on an online-only file, and on one that is kept on the device.
        assert!(is_online_only(0x0040_1620));
        assert!(is_online_only(0x1000));
        assert!(!is_online_only(0x0008_0420));
        assert!(!is_online_only(0x20));
    }

    #[test]
    fn nothing_in_the_background_downloads_and_the_thumbnail_comes_after_opening() {
        let Some(drive) = CloudDrive::new() else { return };
        let photo = drive.add("photo.png", png(640, 480));
        drive.add("twin.png", png(640, 480));
        let film = drive.add("film.mp4", vec![7; 50_000]);
        let song = drive.add("song.mp3", vec![7; 50_000]);
        let raw = drive.add("raw.dng", vec![7; 50_000]);
        std::fs::create_dir(drive.path().join("sub")).unwrap();
        drive.add("sub/inside.png", png(300, 200));

        // Listing knows.
        let listing = crate::scan::scan_folder(drive.path()).unwrap();
        assert_eq!(listing.files.len(), 5);
        assert!(listing.files.iter().all(|f| f.online), "{:?}", listing.files);
        assert!(crate::scan::entry_for(&photo).unwrap().online);

        // The grid's queue: files and a folder's mosaic.
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(cache_dir.path().into()));
        let (tx, rx) = mpsc::channel();
        let queue = ThumbQueue::new(cache.clone(), 4, move |e| tx.send(e).unwrap());
        queue.open_view("v", drive.path());
        let sub = drive.path().join("sub");
        let all = vec![photo.clone(), film.clone(), song.clone(), raw, sub.clone()];
        queue.enqueue("v", all.clone(), Priority::Visible);
        for _ in &all {
            match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                ThumbEvent::Failed { error: MediaError::OnlineOnly(_), .. } => {}
                other => panic!("{other:?}"),
            }
        }
        // The sharp thumbnail, dates and sizes, the hover preview, the duplicate search.
        let md = std::fs::metadata(&photo).unwrap();
        let modified = crate::scan::modified_ms(&md);
        assert!(matches!(cache.large(&photo, md.len(), modified), Err(MediaError::OnlineOnly(_))));
        let db = Mutex::new(crate::db::Db::open_in_memory().unwrap());
        let ask = || vec![crate::media_info::InfoRequest { path: photo.to_string_lossy().into_owned(), size: md.len(), modified_ms: modified }];
        assert_eq!(crate::media_info::media_info_impl(&db, ask()).unwrap()[0].width, None);
        assert_eq!(crate::media_info::dates_taken_impl(&db, ask()).unwrap()[0], crate::media_info::local_wall_clock_ms(modified).unwrap());
        let strips = crate::hover_strip::HoverStrips::new(cache_dir.path().join("strips"));
        assert_eq!(strips.strip(&film, 1), crate::hover_strip::StripReply::None);
        let never = std::sync::atomic::AtomicBool::new(false);
        let report = crate::duplicates::find_duplicates(drive.path(), true, &cache, 2, &never, &|_, _| {}).unwrap();
        assert_eq!((report.scanned, report.online, report.groups.len()), (0, 4, 0));
        assert_eq!(drive.downloads(), 0, "nothing was downloaded");

        // Opening the photo downloads it, once, and Windows tells the folder's watcher.
        let (seen, changes) = mpsc::channel();
        let _watcher = crate::watch::FolderWatcher::start(drive.path(), move |c| drop(seen.send(c))).unwrap();
        assert_eq!(std::fs::read(&photo).unwrap(), png(640, 480));
        assert_eq!(drive.downloads(), 1);
        assert!(!path_online_only(&photo));
        let change = changes.recv_timeout(Duration::from_secs(10)).expect("the watcher reports a downloaded file");
        assert!(change.modified.iter().any(|e| e.name == "photo.png" && !e.online), "{change:?}");

        // Nothing remembered from before stands in the way.
        queue.enqueue("v", vec![photo.clone()], Priority::Visible);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), ThumbEvent::Ready { .. }));
        assert!(cache.large(&photo, md.len(), modified).is_ok());
        assert_eq!(crate::media_info::media_info_impl(&db, ask()).unwrap()[0].width, Some(640));
        std::fs::read(sub.join("inside.png")).unwrap();
        queue.enqueue("v", vec![sub], Priority::Visible);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), ThumbEvent::Ready { .. }), "the folder's preview too");
        assert_eq!(drive.downloads(), 2);
    }

    /// Looks at the attributes of a real synced folder (never opens a file):
    /// `LUMEN_CLOUD_DIR=... cargo test -- --ignored a_real_cloud_folder`.
    #[test]
    #[ignore]
    fn a_real_cloud_folder_shows_which_files_are_online() {
        let Some(root) = std::env::var_os("LUMEN_CLOUD_DIR") else { return };
        let (mut online, mut here, mut stack) = (0, 0, vec![std::path::PathBuf::from(root)]);
        while let Some(dir) = stack.pop() {
            let l = crate::scan::scan_folder(&dir).unwrap();
            online += l.files.iter().filter(|f| f.online).count();
            here += l.files.iter().filter(|f| !f.online).count();
            stack.extend(l.folders.into_iter().map(|f| f.path.into()));
        }
        eprintln!("{online} online-only, {here} on this computer");
        assert!(online > 0);
    }
}
