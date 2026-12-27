//! Add-ons: large parts that are not part of Lumen and are fetched when the user asks for them.
//! Each has a folder of its own in Lumen's data folder. Every file has a fixed address, size and
//! SHA-256; an add-on counts as installed only once all of them have been checked. A download that
//! was interrupted goes on where it stopped.
//!
//! To add one: describe it as an [`Addon`], put it in [`ALL`], show an `AddonControl` in the settings
//! (src/addons/AddonControl.tsx), and ask [`folder_of`] where it is.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use crate::commands::blocking;
use crate::error::MediaError;

/// A file as it lies in the add-on's folder.
pub struct Item {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub struct Download {
    pub url: &'static str,
    pub file: Item,
    /// The files to take out when the download is an archive (`(path inside it, file)`); the
    /// archive itself is not kept. Empty: the download is the file.
    pub unpack: &'static [(&'static str, Item)],
}

pub struct Addon {
    pub id: &'static str,
    pub downloads: &'static [Download],
    /// Licences and sources, saved as `NOTICE.txt` next to the files.
    pub notice: &'static str,
}

/// libmpv, the film engine (see film/mod.rs). scripts/fetch-mpv.ps1 fetches the same file. It is a
/// copy on lumen-public, with its source: the builder deletes its own after 30 days.
pub const FILM_ENGINE: Addon = Addon {
    id: "film-engine",
    downloads: &[Download {
        url: "https://github.com/TheBengine/lumen-public/releases/download/film-engine-1/mpv-dev-lgpl-x86_64-20261226-git-b7b815eabe.7z",
        file: Item { name: "mpv.7z", size: 29_882_591, sha256: "9919897592937602b174658177b70ed88b73a6a713ea44fcf805cb611222b18c" },
        unpack: &[(
            "libmpv-2.dll",
            Item { name: "libmpv-2.dll", size: 104_093_696, sha256: "abcd1fdba5c1e58f076c9740a3fb1f907344215a6db7583ad45342253ca298ee" },
        )],
    }],
    notice: include_str!("film/NOTICE.txt"),
};

/// Subtitles from the speech in a film (see speech.rs): whisper.cpp with Vulkan, built by
/// scripts/build-speech-engine.ps1, the speech model, and the finder of speech.
pub const SPEECH: Addon = Addon {
    id: "speech",
    downloads: &[
        Download {
            url: "https://github.com/TheBengine/lumen-public/releases/download/speech-engine-1/speech-engine-1.zip",
            file: Item { name: "engine.zip", size: 14_051_934, sha256: "379f951d70f67c0769860cb69e36a3bda354636f37ba021aec3824b2201a1f84" },
            unpack: &[(
                "whisper-cli.exe",
                Item { name: crate::speech::ENGINE, size: 44_686_336, sha256: "24339d5229ef17c1f9d73b45849ac65a4f9c8551d7df44b8094ccbebfe992322" },
            )],
        },
        Download {
            url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin",
            file: Item { name: crate::speech::VOICE_FINDER, size: 885_098, sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987" },
            unpack: &[],
        },
        Download {
            url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
            file: Item { name: crate::speech::MODEL, size: 574_041_195, sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2" },
            unpack: &[],
        },
    ],
    notice: include_str!("speech_notice.txt"),
};

pub const ALL: &[&Addon] = &[&FILM_ENGINE, &SPEECH];

const POLL: Duration = Duration::from_millis(250);
/// Written last: the files before it are whole and checked.
const READY: &str = "installed.txt";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

static ROOT: OnceLock<PathBuf> = OnceLock::new();
/// Downloads under way, with their stop signs.
static RUNNING: Mutex<Option<HashMap<&'static str, Arc<AtomicBool>>>> = Mutex::new(None);

/// Called once at start. Clears away what could not be deleted while it was in use.
pub fn init(data_dir: &Path) {
    let root = data_dir.join("addons");
    if let Ok(items) = std::fs::read_dir(&root) {
        for old in items.flatten().filter(|i| i.file_name().to_string_lossy().starts_with(".old-")) {
            if let Err(e) = std::fs::remove_dir_all(old.path()) {
                eprintln!("lumen: could not delete {}: {e}", old.path().display());
            }
        }
    }
    if ROOT.set(root).is_err() {
        eprintln!("lumen: the add-ons folder was set twice");
    }
}

impl Addon {
    fn items(&self) -> impl Iterator<Item = &Item> {
        self.downloads.iter().flat_map(|d| d.unpack.iter().map(|(_, i)| i).chain(d.unpack.is_empty().then_some(&d.file)))
    }
    fn download_size(&self) -> u64 {
        self.downloads.iter().map(|d| d.file.size).sum()
    }
    /// Changes when a new Lumen wants other files: the old ones then no longer count.
    fn stamp(&self) -> String {
        self.items().map(|i| format!("{} {}\n", i.sha256, i.name)).collect()
    }
    fn installed_in(&self, dir: &Path) -> bool {
        std::fs::read_to_string(dir.join(READY)).is_ok_and(|s| s == self.stamp())
            && self.items().all(|i| std::fs::metadata(dir.join(i.name)).is_ok_and(|m| m.len() == i.size))
    }
}

/// The add-on's folder when it is installed and whole.
pub fn folder_of(a: &Addon) -> Option<PathBuf> {
    ROOT.get().map(|r| r.join(a.id)).filter(|d| a.installed_in(d))
}

fn sha256_of(p: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => h.update(&buf[..n]),
        }
    }
}

fn is_item(p: &Path, i: &Item) -> std::io::Result<bool> {
    Ok(std::fs::metadata(p)?.len() == i.size && sha256_of(p)? == i.sha256)
}

fn system_tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("System32").join(name)
}

enum Fetched {
    Whole,
    Stopped,
}

/// Fetches `url` into `part` with Windows' own curl, from where `part` ends.
fn fetch(url: &str, size: u64, part: &Path, stop: &AtomicBool, progress: &dyn Fn(u64)) -> Result<Fetched, MediaError> {
    let have = || std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if have() > size {
        std::fs::remove_file(part)?;
    }
    let mut fresh = have() == 0;
    while have() != size {
        let mut child = crate::ffmpeg::command(&system_tool("curl.exe"))
            .args(["--fail", "--location", "--silent", "--show-error", "--proto", "=https", "--proto-redir", "=https"])
            .args(["--connect-timeout", "20", "--speed-limit", "100", "--speed-time", "60", "--continue-at", "-", "--output"])
            .arg(part)
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| MediaError::Io(format!("Windows' curl could not be started: {e}")))?;
        crate::ffmpeg::ends_with_lumen(&child);
        let status = loop {
            if stop.load(Ordering::Acquire) {
                child.kill()?;
                child.wait()?;
                return Ok(Fetched::Stopped);
            }
            if let Some(s) = child.try_wait()? {
                break s;
            }
            progress(have());
            std::thread::sleep(POLL);
        };
        if status.success() {
            break;
        }
        let mut said = String::new();
        if let Some(mut e) = child.stderr.take() {
            e.read_to_string(&mut said)?;
        }
        match status.code() {
            // The server can't go on in the middle (or not with this part): once from the start.
            Some(33 | 36) if !fresh => {
                std::fs::remove_file(part)?;
                fresh = true;
            }
            Some(23) => return Err(MediaError::Io(format!("the file could not be written, the disk may be full ({})", said.trim()))),
            _ => return Err(MediaError::Io(format!("the download stopped: {}", said.trim()))),
        }
    }
    progress(have());
    Ok(Fetched::Whole)
}

fn unpack(archive: &Path, d: &Download, dir: &Path) -> Result<(), MediaError> {
    let out = dir.join("unpacking");
    if out.exists() {
        std::fs::remove_dir_all(&out)?;
    }
    std::fs::create_dir(&out)?;
    let res = crate::ffmpeg::command(&system_tool("tar.exe"))
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&out)
        .args(d.unpack.iter().map(|(inside, _)| *inside))
        .output()?;
    if !res.status.success() {
        return Err(MediaError::Decode(format!("the download could not be unpacked: {}", String::from_utf8_lossy(&res.stderr).trim())));
    }
    for (inside, item) in d.unpack {
        let from = out.join(inside);
        if !is_item(&from, item)? {
            return Err(MediaError::Decode(format!("{} is not the expected file", item.name)));
        }
        std::fs::rename(&from, dir.join(item.name))?;
    }
    std::fs::remove_dir_all(&out)?;
    Ok(())
}

/// Fetches, checks and unpacks everything that is missing. False when it was stopped.
fn install_in(a: &Addon, dir: &Path, stop: &AtomicBool, progress: &dyn Fn(u64)) -> Result<bool, MediaError> {
    if a.installed_in(dir) {
        return Ok(true);
    }
    std::fs::create_dir_all(dir)?;
    let mut before = 0;
    for d in a.downloads {
        // Whole and checked before an earlier break.
        let there = d.unpack.is_empty() && dir.join(d.file.name).exists() && is_item(&dir.join(d.file.name), &d.file)?;
        if !there {
            let part = dir.join(format!("{}.part", d.file.name));
            if let Fetched::Stopped = fetch(d.url, d.file.size, &part, stop, &|n| progress(before + n))? {
                return Ok(false);
            }
            if !is_item(&part, &d.file)? {
                std::fs::remove_file(&part)?;
                return Err(MediaError::Decode(format!("{} is not the expected file. Try again.", d.file.name)));
            }
            if d.unpack.is_empty() {
                std::fs::rename(&part, dir.join(d.file.name))?;
            } else {
                unpack(&part, d, dir)?;
                std::fs::remove_file(&part)?;
            }
        }
        before += d.file.size;
        progress(before);
    }
    std::fs::write(dir.join("NOTICE.txt"), a.notice)?;
    std::fs::write(dir.join(READY), a.stamp())?;
    Ok(true)
}

/// Deletes the add-on, also a half download. A file in use can't be deleted but can be moved: it
/// goes away at the next start.
fn remove_in(root: &Path, id: &str) -> Result<(), MediaError> {
    let dir = root.join(id);
    if !dir.exists() {
        return Ok(());
    }
    let old = root.join(format!(".old-{id}-{}", crate::db::now_ms()));
    std::fs::rename(&dir, &old)?;
    if let Err(e) = std::fs::remove_dir_all(&old) {
        eprintln!("lumen: {} is deleted at the next start: {e}", old.display());
    }
    Ok(())
}

fn find(id: &str) -> Result<&'static Addon, MediaError> {
    ALL.iter().copied().find(|a| a.id == id).ok_or_else(|| MediaError::NotFound(format!("add-on {id}")))
}
fn root() -> Result<&'static PathBuf, MediaError> {
    ROOT.get().ok_or_else(|| MediaError::Io("the add-ons folder is not known yet".into()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonStatus {
    pub installed: bool,
    pub downloading: bool,
    /// Bytes fetched so far (also of a download that was stopped), and in all.
    pub done: u64,
    pub total: u64,
}

fn status(a: &'static Addon) -> Result<AddonStatus, MediaError> {
    let dir = root()?.join(a.id);
    let len = |name: String| std::fs::metadata(dir.join(name)).map(|m| m.len()).unwrap_or(0);
    Ok(AddonStatus {
        installed: a.installed_in(&dir),
        downloading: lock(&RUNNING).as_ref().is_some_and(|r| r.contains_key(a.id)),
        done: a.downloads.iter().map(|d| len(format!("{}.part", d.file.name)).max(if d.unpack.is_empty() { len(d.file.name.into()) } else { 0 })).sum(),
        total: a.download_size(),
    })
}

#[tauri::command]
pub async fn addon_status(app: AppHandle, id: String) -> Result<AddonStatus, MediaError> {
    blocking(&app, move |_, _| status(find(&id)?)).await
}

#[derive(Debug, Clone, Serialize)]
struct Progress {
    id: &'static str,
    done: u64,
    total: u64,
}

/// Answers when the add-on is installed (true) or the download was stopped (false); `addon` events
/// tell how far it is.
#[tauri::command]
pub async fn addon_install(app: AppHandle, id: String) -> Result<bool, MediaError> {
    let a = find(&id)?;
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut running = lock(&RUNNING);
        let running = running.get_or_insert_default();
        if running.contains_key(a.id) {
            return Err(MediaError::InUse("it is being downloaded already".into()));
        }
        running.insert(a.id, stop.clone());
    }
    let res = blocking(&app, move |app, _| {
        install_in(a, &root()?.join(a.id), &stop, &|done| {
            if let Err(e) = app.emit("addon", Progress { id: a.id, done, total: a.download_size() }) {
                eprintln!("lumen: could not tell how far a download is: {e}");
            }
        })
    })
    .await;
    if let Some(r) = lock(&RUNNING).as_mut() {
        r.remove(a.id);
    }
    if let Err(e) = &res {
        eprintln!("lumen: add-on {}: {e}", a.id);
    }
    res
}

/// Stops the download; what was fetched stays for the next time.
#[tauri::command]
pub fn addon_stop(id: String) {
    if let Some(stop) = lock(&RUNNING).as_ref().and_then(|r| r.get(id.as_str())) {
        stop.store(true, Ordering::Release);
    }
}

#[tauri::command]
pub async fn addon_remove(app: AppHandle, id: String) -> Result<(), MediaError> {
    blocking(&app, move |_, _| {
        let a = find(&id)?;
        if lock(&RUNNING).as_ref().is_some_and(|r| r.contains_key(a.id)) {
            return Err(MediaError::InUse("it is being downloaded".into()));
        }
        remove_in(root()?, a.id)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    // "abc"
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const PLAIN: Addon = Addon {
        id: "plain",
        downloads: &[Download { url: "https://127.0.0.1:9/abc", file: Item { name: "abc.bin", size: 3, sha256: ABC }, unpack: &[] }],
        notice: "n",
    };
    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_whole_part_is_checked_and_installed_without_the_net() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plain");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("abc.bin.part"), "abc").unwrap();
        assert!(!PLAIN.installed_in(&dir));
        assert!(install_in(&PLAIN, &dir, &GO, &|_| {}).unwrap());
        assert!(PLAIN.installed_in(&dir));
        assert!(!dir.join("abc.bin.part").exists());
        // A file cut short no longer counts.
        std::fs::write(dir.join("abc.bin"), "ab").unwrap();
        assert!(!PLAIN.installed_in(&dir));
        remove_in(tmp.path(), "plain").unwrap();
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_wrong_file_is_thrown_away() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("abc.bin.part"), "abd").unwrap();
        assert!(matches!(install_in(&PLAIN, tmp.path(), &GO, &|_| {}), Err(MediaError::Decode(_))));
        assert!(!tmp.path().join("abc.bin.part").exists());
        assert!(!PLAIN.installed_in(tmp.path()));
    }

    #[test]
    fn a_download_that_fails_says_so_and_keeps_its_part() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("abc.bin.part"), "ab").unwrap();
        assert!(matches!(install_in(&PLAIN, tmp.path(), &GO, &|_| {}), Err(MediaError::Io(_))));
        assert_eq!(std::fs::read(tmp.path().join("abc.bin.part")).unwrap(), b"ab");
    }

    #[test]
    fn stopping_keeps_the_part() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("abc.bin.part"), "ab").unwrap();
        assert!(!install_in(&PLAIN, tmp.path(), &AtomicBool::new(true), &|_| {}).unwrap());
        assert!(tmp.path().join("abc.bin.part").exists());
    }

    #[test]
    fn takes_listed_files_out_of_an_archive() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("in")).unwrap();
        std::fs::write(tmp.path().join("in").join("abc.txt"), "abc").unwrap();
        std::fs::write(tmp.path().join("in").join("other.txt"), "x").unwrap();
        let zip = tmp.path().join("a.zip");
        let made = crate::ffmpeg::command(&system_tool("tar.exe")).args(["-a", "-cf"]).arg(&zip).arg("-C").arg(tmp.path()).arg("in").status().unwrap();
        assert!(made.success());
        let d = Download { url: "", file: Item { name: "a.zip", size: 0, sha256: "" }, unpack: &[("in/abc.txt", Item { name: "abc.bin", size: 3, sha256: ABC })] };
        let dir = tmp.path().join("out");
        std::fs::create_dir(&dir).unwrap();
        unpack(&zip, &d, &dir).unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|i| i.unwrap().file_name()).collect();
        assert_eq!(names, ["abc.bin"]);
    }

    /// By hand, before a release: fetches an add-on from the net, as Settings does.
    /// LUMEN_ADDON=speech cargo test --lib fetches_an_addon -- --ignored --nocapture
    #[test]
    #[ignore = "downloads hundreds of MB"]
    fn fetches_an_addon() {
        let a = find(&std::env::var("LUMEN_ADDON").unwrap()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(a.id);
        let seen = std::cell::Cell::new(0);
        assert!(install_in(a, &dir, &AtomicBool::new(false), &|n| seen.set(n)).unwrap());
        assert_eq!(seen.get(), a.download_size());
        assert!(a.installed_in(&dir));
        for i in a.items() {
            assert!(is_item(&dir.join(i.name), i).unwrap(), "{}", i.name);
        }
        remove_in(root.path(), a.id).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn ids_and_hashes_are_well_formed() {
        for a in ALL {
            assert!(a.id.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
            for d in a.downloads {
                assert!(d.url.starts_with("https://"));
                for i in std::iter::once(&d.file).chain(d.unpack.iter().map(|(_, i)| i)) {
                    assert!(i.sha256.len() == 64 && i.size > 0, "{}", i.name);
                }
            }
        }
    }
}
