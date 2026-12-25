//! What kind of disk a folder is on, and taking turns on the ones with a moving head. There the
//! background reads fewer files at a time and stands back while the screen is being read; the
//! decoding still runs on every core. Solid-state disks, network shares and disks that do not say are left alone. No Tauri dependency.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::edit::output::wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKind {
    /// No moving parts: many reads at once are fine.
    Solid,
    /// A hard disk, by its number in this computer (its partitions share the one head).
    Spinning(u32),
    Network,
    /// It does not say (many USB and memory card readers): treated as before.
    Unknown,
}

/// An answer is asked for again after this long: a drive letter can become another disk.
const ANSWER_FOR: Duration = Duration::from_secs(60);
/// Files read from one hard disk at the same time in the background. Measured: the disk sorts many
/// requests into a good order itself, so one or four at a time make a whole folder slower, while
/// fifteen make what is on screen wait for them.
const BACKGROUND_READERS: usize = 8;
/// Folders remembered at most.
const FOLDERS: usize = 512;

const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The kind of disk the folder `dir` is on, remembered for a minute. Asks the disk's driver, not
/// the disk, and needs no administrator rights; never call it on the UI thread all the same.
pub fn kind_of(dir: &Path) -> DiskKind {
    static KNOWN: OnceLock<Mutex<HashMap<PathBuf, (Instant, DiskKind)>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Mutex::default);
    if let Some((at, kind)) = lock(known).get(dir) {
        if at.elapsed() < ANSWER_FOR {
            return *kind;
        }
    }
    // Asked without the lock: a sleeping or missing drive must not hold up the others.
    let kind = ask(dir).unwrap_or(DiskKind::Unknown);
    let mut known = lock(known);
    if known.len() >= FOLDERS {
        known.clear();
    }
    known.insert(dir.to_path_buf(), (Instant::now(), kind));
    kind
}

fn ask(dir: &Path) -> windows::core::Result<DiskKind> {
    let path = wide(dir);
    let mut root = vec![0u16; path.len().max(260) + 1];
    // SAFETY: `path` is NUL-terminated and `root` a valid buffer.
    unsafe { GetVolumePathNameW(PCWSTR(path.as_ptr()), &mut root) }?;
    // SAFETY: `root` holds the NUL-terminated root now.
    match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
        DRIVE_REMOTE => return Ok(DiskKind::Network),
        DRIVE_CDROM => return Ok(DiskKind::Unknown),
        _ => {}
    }
    let mut volume = [0u16; 64];
    // SAFETY: as above; a volume name is at most 50 characters.
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut volume) }?;
    // `\\?\Volume{…}\` is the volume's root folder; without the backslash it is the volume itself.
    if let Some(end) = volume.iter().position(|c| *c == 0) {
        if end > 0 && volume[end - 1] == u16::from(b'\\') {
            volume[end - 1] = 0;
        }
    }
    // SAFETY: a NUL-terminated name; access 0 only asks about the device and needs no rights.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(volume.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }?;
    let kind = ask_device(handle);
    // SAFETY: `handle` came from CreateFileW above and is closed exactly once.
    if let Err(e) = unsafe { CloseHandle(handle) } {
        eprintln!("lumen: CloseHandle failed for the disk of {}: {e}", dir.display());
    }
    kind
}

fn ask_device(volume: HANDLE) -> windows::core::Result<DiskKind> {
    let query = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceSeekPenaltyProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    // Zeroed bytes, not the struct: its last field is a bool the driver writes.
    let mut answer = [0u8; size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()];
    let mut got = 0u32;
    // SAFETY: both buffers are valid for the sizes given and outlive the call.
    unsafe {
        DeviceIoControl(
            volume,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const _),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(answer.as_mut_ptr() as *mut _),
            answer.len() as u32,
            Some(&mut got),
            None,
        )
    }?;
    let seeks = std::mem::offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty);
    if (got as usize) <= seeks {
        return Ok(DiskKind::Unknown);
    }
    if answer[seeks] == 0 {
        return Ok(DiskKind::Solid);
    }
    let mut number = STORAGE_DEVICE_NUMBER::default();
    // SAFETY: as above.
    unsafe {
        DeviceIoControl(
            volume,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            0,
            Some(&mut number as *mut _ as *mut _),
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            Some(&mut got),
            None,
        )
    }?;
    Ok(DiskKind::Spinning(number.DeviceNumber))
}

/// Who waits for a disk: what is on screen goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    OnScreen,
    Background,
}

#[derive(Default)]
struct Waiting {
    /// Files being read now, for the screen and in the background.
    reading: [usize; 2],
    next: u64,
    line: BTreeSet<(Urgency, u64)>,
}

impl Waiting {
    /// Whether one more may read. Work for the screen always may, and nothing in the background starts
    /// while it reads.
    fn may(&self, urgency: Urgency) -> bool {
        let [screen, background] = self.reading;
        urgency == Urgency::OnScreen || (screen == 0 && background < BACKGROUND_READERS)
    }
}

/// The line in front of one disk.
#[derive(Default)]
struct Line {
    state: Mutex<Waiting>,
    moved: Condvar,
}

/// The right to read from a disk, given on when dropped.
struct Turn(Arc<Line>, Urgency);

impl Line {
    /// Waits until the disk has room for one more and nobody more urgent, or as urgent and earlier, waits for it.
    fn wait(self: &Arc<Line>, urgency: Urgency) -> Turn {
        let mut st = lock(&self.state);
        let me = (urgency, st.next);
        st.next += 1;
        st.line.insert(me);
        while !st.may(urgency) || st.line.first() != Some(&me) {
            st = self.moved.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.line.remove(&me);
        st.reading[urgency as usize] += 1;
        drop(st);
        // The next in line may fit beside this one.
        self.moved.notify_all();
        Turn(self.clone(), urgency)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        lock(&self.0.state).reading[self.1 as usize] -= 1;
        self.0.moved.notify_all();
    }
}

/// The line of the disk `path` is on; None where reading at the same time does no harm.
fn line_for(path: &Path) -> Option<Arc<Line>> {
    static LINES: OnceLock<Mutex<HashMap<u32, Arc<Line>>>> = OnceLock::new();
    let DiskKind::Spinning(disk) = kind_of(path.parent()?) else { return None };
    Some(lock(LINES.get_or_init(Mutex::default)).entry(disk).or_default().clone())
}

/// Files up to this size are read in one go before they are decoded.
const READ_AHEAD_UP_TO: u64 = 64 << 20;

/// Before a picture is decoded from a hard disk: waits for the disk and reads the file through once,
/// so it is in Windows' memory and the decoder (on this thread, beside the others) finds it there.
/// Does nothing on other disks, or for files too large for that. A file that can't be read is left
/// for the decoder to report.
pub fn read_ahead(path: &Path, urgency: Urgency) {
    let Some(line) = line_for(path) else { return };
    let _turn = line.wait(urgency);
    let Ok(mut file) = std::fs::File::open(path) else { return };
    if !file.metadata().is_ok_and(|m| m.len() <= READ_AHEAD_UP_TO) {
        return;
    }
    let mut buf = vec![0u8; 1 << 20];
    while matches!(file.read(&mut buf), Ok(n) if n > 0) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computers_disks_answer() {
        let kind = kind_of(&std::env::temp_dir());
        eprintln!("temp folder: {kind:?}");
        assert_ne!(kind, DiskKind::Network);
        for d in b'C'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", d as char));
            if root.exists() {
                eprintln!("{}: {:?}", root.display(), kind_of(&root));
            }
        }
        assert_eq!(kind_of(Path::new(r"\\?\Volume{00000000-0000-0000-0000-000000000000}\nowhere")), DiskKind::Unknown);
    }

    #[test]
    fn what_is_on_screen_goes_first() {
        let line = Arc::<Line>::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut reading: Vec<Turn> = (0..BACKGROUND_READERS).map(|_| line.wait(Urgency::Background)).collect();
        let mut threads = Vec::new();
        for (i, urgency) in [Urgency::Background, Urgency::Background].into_iter().enumerate() {
            let (l, order) = (line.clone(), order.clone());
            threads.push(std::thread::spawn(move || {
                let _turn = l.wait(urgency);
                lock(&order).push(i);
            }));
            // In line before the next one comes.
            while lock(&line.state).line.len() <= i {
                std::thread::yield_now();
            }
        }
        assert!(lock(&order).is_empty());
        // The screen does not wait for the background, which waits for it even when there is room.
        let screen = line.wait(Urgency::OnScreen);
        reading.pop();
        std::thread::sleep(Duration::from_millis(30));
        assert!(lock(&order).is_empty());
        drop(screen);
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(*lock(&order), [0, 1]);
        assert_eq!(lock(&line.state).reading, [0, BACKGROUND_READERS - 1]);
    }

    #[test]
    fn a_panic_while_reading_gives_the_turn_on() {
        let line = Arc::<Line>::default();
        let l = line.clone();
        assert!(std::thread::spawn(move || {
            let _turn = l.wait(Urgency::Background);
            panic!("while reading");
        })
        .join()
        .is_err());
        assert_eq!(lock(&line.state).reading, [0, 0]);
    }
}
