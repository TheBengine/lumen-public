use crate::error::MediaError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub path: String,
    pub name: String,
    pub kind: MediaKind,
    pub ext: String,
    pub size: u64,
    pub modified_ms: i64,
    /// A thumbnail for this version of the file is cached (set by `open_folder`), so the grid
    /// can show it at once without waiting for an event.
    #[serde(default, skip_serializing_if = "is_false")]
    pub thumb: bool,
    /// Only in the cloud: reading it would download it (cloud.rs), so nothing speculative does.
    #[serde(default, skip_serializing_if = "is_false")]
    pub online: bool,
    /// Name order (name_order.rs): the web layer sorts with plain string compares.
    #[serde(default)]
    pub sort_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub path: String,
    pub name: String,
    pub modified_ms: i64,
    /// Size as the directory entry reports it (0 for folders on NTFS); part of the thumbnail key.
    #[serde(default)]
    pub size: u64,
    /// The folder's preview mosaic is cached.
    #[serde(default, skip_serializing_if = "is_false")]
    pub thumb: bool,
    #[serde(default)]
    pub sort_key: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub path: String,
    pub folders: Vec<FolderEntry>,
    pub files: Vec<Entry>,
}

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "avif", "bmp", "jxl", "heic", "heif",
    // Through the codecs Windows ships (WIC); shown, not editable.
    "tif", "tiff", "ico", "cur", "jfif", "jpe", "dds",
    // Drawn in Rust (vector), the merged picture of Photoshop documents (psd).
    "svg", "svgz", "psd", "psb",
];
/// Camera raw formats: shown through the JPEG the camera embedded (see raw_preview), else
/// decoded by Windows' Raw Image Extension (WIC); thumbnails from Windows' shell.
const RAW_EXTS: &[&str] = &[
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw", "x3f", "3fr", "erf", "kdc", "mrw", "rwl", "iiq",
];

/// A camera raw extension (lowercase).
pub fn is_raw(ext: &str) -> bool {
    RAW_EXTS.contains(&ext)
}
const VIDEO_EXTS: &[&str] = &[
    "mp4", "webm", "mov", "mkv", "avi", "wmv", "m4v", "ts", "mts", "m2ts", "m2t", "mpg", "mpeg", "m2v", "vob", "flv", "f4v", "3gp", "3g2", "ogv",
    "asf", "divx", "mxf",
];
const AUDIO_EXTS: &[&str] = &[
    "mp3", "aac", "m4a", "m4b", "flac", "wav", "ogg", "oga", "opus", "weba", "wma", "aif", "aiff", "aifc", "amr", "mp2", "mka", "caf",
    // Read through FFmpeg when it is installed.
    "wv", "ape", "tta", "mpc", "dsf", "dff", "ac3", "dts", "tak",
];

const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;

pub fn classify(path: &Path) -> Option<(MediaKind, String)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let kind = if IMAGE_EXTS.contains(&ext.as_str()) || is_raw(&ext) {
        MediaKind::Image
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        MediaKind::Video
    } else if AUDIO_EXTS.contains(&ext.as_str()) {
        MediaKind::Audio
    } else {
        return None;
    };
    Some((kind, ext))
}

pub fn is_playable_video(ext: &str) -> bool {
    matches!(ext, "mp4" | "webm" | "mov" | "m4v")
}

/// Formats the webview cannot show itself: the viewer gets a decoded preview.
pub fn needs_decoded_preview(ext: &str) -> bool {
    matches!(ext, "jxl" | "heic" | "heif" | "tif" | "tiff" | "ico" | "cur" | "dds" | "svg" | "svgz" | "psd" | "psb") || is_raw(ext)
}

/// Image formats the editor can open.
pub fn is_editable_image(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "jfif" | "png" | "webp" | "gif" | "bmp" | "jxl" | "heic" | "heif" | "avif")
}

/// True when the GIF has a second frame. Only the first two frames are decoded.
/// If frame 1 decodes but frame 2 fails, the error is logged and the file is treated as not
/// animated (it is still a usable still image); if frame 1 itself fails, the error is returned.
pub fn is_animated_gif(path: &Path) -> Result<bool, MediaError> {
    use image::AnimationDecoder;
    let file = std::fs::File::open(path)?;
    let decoder = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file))
        .map_err(|e| MediaError::Decode(e.to_string()))?;
    let mut frames = decoder.into_frames().take(2);
    match frames.next() {
        Some(Ok(_)) => {}
        Some(Err(e)) => return Err(MediaError::Decode(e.to_string())),
        None => return Ok(false),
    }
    match frames.next() {
        Some(Ok(_)) => Ok(true),
        Some(Err(e)) => {
            eprintln!("gif {}: second frame failed to decode, treating as still: {e}", path.display());
            Ok(false)
        }
        None => Ok(false),
    }
}

/// Whether hidden files and folders are listed (the "Hidden" toggle; on by default).
static SHOW_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_show_hidden(show: bool) {
    SHOW_HIDDEN.store(show, std::sync::atomic::Ordering::Relaxed);
}

pub fn show_hidden() -> bool {
    SHOW_HIDDEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Left out of listings: protected operating-system items (hidden and system, as Explorer hides
/// them even with hidden items shown), and hidden items while the toggle is off.
pub(crate) fn is_left_out(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    let a = md.file_attributes();
    let protected = a & (ATTR_HIDDEN | ATTR_SYSTEM) == ATTR_HIDDEN | ATTR_SYSTEM;
    protected || (a & ATTR_HIDDEN != 0 && !show_hidden())
}

pub(crate) fn modified_ms(md: &std::fs::Metadata) -> i64 {
    use std::time::UNIX_EPOCH;
    match md.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_millis() as i64,
            Err(e) => -(e.duration().as_millis() as i64),
        },
        Err(_) => 0,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `.ts` and `.mts` are also TypeScript. Below this size no file with such a name is opened to
/// find out: source files are smaller, recordings are larger.
const MIN_TRANSPORT_STREAM: u64 = 256 * 1024;

/// Whether a file named `.ts` or `.mts` is a recording and not TypeScript: a transport stream has
/// the byte 0x47 every 188 bytes (every 192, four bytes in, in the Blu-ray and camera form).
/// An online-only file is judged by its size: reading it would download it.
fn is_transport_stream(path: &Path, md: &std::fs::Metadata) -> bool {
    use std::io::Read;
    if md.len() < MIN_TRANSPORT_STREAM {
        return false;
    }
    if crate::cloud::online_only(md) {
        return true;
    }
    let mut head = [0u8; 4 + 192 * 2 + 1];
    if let Err(e) = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)) {
        eprintln!("scan: can't tell what {} is: {e}", path.display());
        return false;
    }
    let sync = |start: usize, step: usize| (0..3).all(|i| head[start + i * step] == 0x47);
    sync(0, 188) || sync(4, 192)
}

fn build_entry(path: &Path, md: &std::fs::Metadata) -> Option<Entry> {
    // A video or sound export still being written (or left by a crash) is not a file to show.
    if crate::video_commands::is_partial_export(&file_name(path)) {
        return None;
    }
    let (kind, ext) = classify(path)?;
    if matches!(ext.as_str(), "ts" | "mts") && !is_transport_stream(path, md) {
        return None;
    }
    let name = file_name(path);
    Some(Entry {
        path: path.to_string_lossy().into_owned(),
        sort_key: crate::name_order::sort_key(&name),
        name,
        kind,
        ext,
        size: md.len(),
        modified_ms: modified_ms(md),
        thumb: false,
        online: crate::cloud::online_only(md),
    })
}

pub(crate) fn folder_entry(path: &Path, md: &std::fs::Metadata) -> FolderEntry {
    let name = file_name(path);
    FolderEntry {
        path: path.to_string_lossy().into_owned(),
        sort_key: crate::name_order::sort_key(&name),
        name,
        modified_ms: modified_ms(md),
        size: md.len(),
        thumb: false,
    }
}

/// Metadata of a directory entry. On Windows `DirEntry::metadata` comes free with the directory
/// listing (no open, no extra system call); only symlinks and junctions are followed with a real
/// stat, so linked folders list as folders.
pub(crate) fn dir_entry_metadata(item: &std::fs::DirEntry) -> std::io::Result<std::fs::Metadata> {
    if item.file_type()?.is_symlink() {
        std::fs::metadata(item.path())
    } else {
        item.metadata()
    }
}

/// Compares names as people read them: case-insensitive, with runs of digits compared as
/// numbers ("IMG_2" before "IMG_10"). Close to the grid's `Intl.Collator({numeric: true})`, so
/// a listing sorted here is (nearly) already in the grid's name order.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let run = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(&c) = it.peek().filter(|c| c.is_ascii_digit()) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (ra, rb) = (run(&mut x), run(&mut y));
                let (ta, tb) = (ra.trim_start_matches('0'), rb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
    // Equal as read ("a" / "A", "01" / "1"): fall back to the exact text so the order is total.
    a.cmp(b)
}

/// Single pass over the directory. Folders and files come back in natural name order (the grid
/// sorts again for other orders; for names that sort is then almost free).
/// Non-media files and protected system items are skipped; hidden ones too while the toggle is off.
pub fn scan_folder(path: &Path) -> Result<FolderListing, MediaError> {
    let rd = std::fs::read_dir(path)?;
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for item in rd {
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                eprintln!("scan: skipping unreadable entry in {}: {e}", path.display());
                continue;
            }
        };
        let p = item.path();
        let ft = match item.file_type() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("scan: skipping {}: {e}", p.display());
                continue;
            }
        };
        // Plain files that are not media are skipped before any metadata is read.
        if ft.is_file() && classify(&p).is_none() {
            continue;
        }
        let md = match dir_entry_metadata(&item) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("scan: skipping {}: {e}", p.display());
                continue;
            }
        };
        if is_left_out(&md) {
            continue;
        }
        if md.is_dir() {
            folders.push(folder_entry(&p, &md));
        } else if let Some(e) = build_entry(&p, &md) {
            files.push(e);
        }
    }
    folders.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    files.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(FolderListing {
        path: path.to_string_lossy().into_owned(),
        folders,
        files,
    })
}

/// The path itself if it exists, otherwise its closest existing ancestor.
pub fn nearest_existing(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|p| p.exists()).map(Path::to_path_buf)
}

/// Entry for a single media file; `None` if missing, not a file, hidden/system or not media.
pub fn entry_for(path: &Path) -> Option<Entry> {
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() || is_left_out(&md) {
        return None;
    }
    build_entry(path, &md)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn animated_gif_detection() {
        use image::{codecs::gif::GifEncoder, Delay, Frame, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str, n: usize| {
            let p = dir.path().join(name);
            let mut enc = GifEncoder::new(fs::File::create(&p).unwrap());
            let frames = (0..n).map(|i| {
                Frame::from_parts(
                    RgbaImage::from_pixel(4, 4, image::Rgba([(i * 80) as u8, 0, 0, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                )
            });
            enc.encode_frames(frames).unwrap();
            drop(enc);
            p
        };
        assert!(is_animated_gif(&make("two.gif", 2)).unwrap());
        assert!(!is_animated_gif(&make("one.gif", 1)).unwrap());
        let bad = dir.path().join("bad.gif");
        fs::write(&bad, b"nope").unwrap();
        assert!(is_animated_gif(&bad).is_err());
        assert!(is_editable_image("avif") && is_editable_image("gif") && !is_editable_image("mp4"));
    }

    #[test]
    fn classify_is_case_insensitive() {
        assert_eq!(classify(Path::new("IMG_0001.HEIC")), Some((MediaKind::Image, "heic".to_string())));
        assert_eq!(classify(Path::new("scan.TIF")), Some((MediaKind::Image, "tif".to_string())));
        assert_eq!(classify(Path::new("_DSC1234.NEF")), Some((MediaKind::Image, "nef".to_string())));
        assert_eq!(classify(Path::new("IMG_1.CR3")), Some((MediaKind::Image, "cr3".to_string())));
        assert!(!is_editable_image("tif") && !is_editable_image("nef") && is_raw("arw") && !is_raw("jpg"));
        // A .jfif is a plain JPEG.
        assert!(is_editable_image("jfif"));
        assert_eq!(classify(Path::new("clip.MP4")), Some((MediaKind::Video, "mp4".to_string())));
        assert_eq!(classify(Path::new("song.Flac")), Some((MediaKind::Audio, "flac".to_string())));
        assert_eq!(classify(Path::new("notes.txt")), None);
        assert_eq!(classify(Path::new("noext")), None);
    }

    #[test]
    fn ext_helpers() {
        assert!(is_playable_video("mp4") && is_playable_video("webm") && is_playable_video("mov"));
        assert!(!is_playable_video("mkv"));
        assert!(needs_decoded_preview("jxl") && needs_decoded_preview("heic") && needs_decoded_preview("heif"));
        assert!(!needs_decoded_preview("png"));
        assert!(needs_decoded_preview("tiff") && needs_decoded_preview("cr3") && needs_decoded_preview("dng"));
        assert!(needs_decoded_preview("cr3") && needs_decoded_preview("nef") && !is_editable_image("arw"));
        assert!(needs_decoded_preview("svg") && needs_decoded_preview("psd") && !is_editable_image("svg") && !is_editable_image("psb"));
        assert_eq!(classify(Path::new("logo.SVG")), Some((MediaKind::Image, "svg".to_string())));
        assert_eq!(classify(Path::new("DSC_0001.NEF")), Some((MediaKind::Image, "nef".to_string())));
    }

    #[test]
    fn scan_lists_folders_and_media_only() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.jpg"), [0u8; 10]).unwrap();
        fs::write(t.path().join("b.mkv"), [0u8; 20]).unwrap();
        fs::write(t.path().join("c.txt"), b"x").unwrap();
        fs::create_dir(t.path().join("sub")).unwrap();
        let l = scan_folder(t.path()).unwrap();
        assert_eq!(l.folders.len(), 1);
        assert_eq!(l.folders[0].name, "sub");
        assert_eq!(l.files.len(), 2);
        let a = l.files.iter().find(|e| e.name == "a.jpg").unwrap();
        assert_eq!((a.kind, a.size, a.ext.as_str()), (MediaKind::Image, 10, "jpg"));
        assert!(a.modified_ms > 0);
        let b = l.files.iter().find(|e| e.name == "b.mkv").unwrap();
        assert_eq!((b.kind, b.size), (MediaKind::Video, 20));
        assert!(!a.path.starts_with(r"\?\"));
    }

    #[test]
    fn scan_lists_hidden_items_unless_turned_off() {
        let t = tempfile::tempdir().unwrap();
        let hidden = t.path().join("h.jpg");
        fs::write(&hidden, b"x").unwrap();
        fs::write(t.path().join("v.jpg"), b"x").unwrap();
        let hd = t.path().join("hidden_dir");
        fs::create_dir(&hd).unwrap();
        for p in [&hidden, &hd] {
            let s = std::process::Command::new("attrib").arg("+h").arg(p).status().unwrap();
            assert!(s.success());
        }
        // Shown by default (the toggle is on), left out while it is off.
        let l = scan_folder(t.path()).unwrap();
        assert_eq!((l.files.len(), l.folders.len()), (2, 1));
        set_show_hidden(false);
        let l = scan_folder(t.path()).unwrap();
        set_show_hidden(true);
        assert_eq!(l.files.len(), 1);
        assert_eq!(l.files[0].name, "v.jpg");
        assert!(l.folders.is_empty());
        // Protected system items (hidden + system) never show.
        let s = std::process::Command::new("attrib").arg("+h").arg("+s").arg(&hidden).status().unwrap();
        assert!(s.success());
        assert_eq!(scan_folder(t.path()).unwrap().files.len(), 1);
    }

    #[test]
    fn natural_order_reads_numbers_as_numbers() {
        use std::cmp::Ordering::*;
        assert_eq!(natural_cmp("IMG_2.jpg", "IMG_10.jpg"), Less);
        assert_eq!(natural_cmp("img_10.jpg", "IMG_9.jpg"), Greater);
        assert_eq!(natural_cmp("a", "B"), Less);
        assert_eq!(natural_cmp("Beach", "beach"), Less); // equal as read, then exact text
        assert_eq!(natural_cmp("x007", "x7"), Less);
        assert_eq!(natural_cmp("x", "x1"), Less);
        assert_eq!(natural_cmp("2024-03-01 1.jpg", "2024-03-01 01.jpg"), Greater);
        let mut names = vec!["10.png", "9.png", "1.png", "a 2.png", "A 10.png", "b.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["1.png", "9.png", "10.png", "a 2.png", "A 10.png", "b.png"]);
    }

    #[test]
    fn scan_returns_natural_name_order() {
        let t = tempfile::tempdir().unwrap();
        for n in ["IMG_10.jpg", "IMG_2.jpg", "img_1.jpg"] {
            fs::write(t.path().join(n), b"x").unwrap();
        }
        for n in ["Folder 10", "folder 9"] {
            fs::create_dir(t.path().join(n)).unwrap();
        }
        let l = scan_folder(t.path()).unwrap();
        let files: Vec<&str> = l.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(files, ["img_1.jpg", "IMG_2.jpg", "IMG_10.jpg"]);
        let folders: Vec<&str> = l.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(folders, ["folder 9", "Folder 10"]);
        assert!(l.files.iter().all(|f| !f.thumb));
    }

    #[test]
    fn junctions_list_as_folders() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        fs::create_dir(&real).unwrap();
        let link = t.path().join("link");
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "mklink /J failed");
        let l = scan_folder(t.path()).unwrap();
        let names: Vec<&str> = l.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["link", "real"]);
    }

    #[test]
    fn thumb_flag_is_left_out_of_json_when_false() {
        let e = Entry {
            path: "C:\\a.jpg".into(),
            name: "a.jpg".into(),
            kind: MediaKind::Image,
            ext: "jpg".into(),
            size: 1,
            modified_ms: 2,
            thumb: false,
            online: false,
            sort_key: String::new(),
        };
        let v = serde_json::to_value(&e).unwrap();
        assert!(v.get("thumb").is_none());
        let v = serde_json::to_value(Entry { thumb: true, ..e }).unwrap();
        assert_eq!(v["thumb"], true);
    }

    #[test]
    fn scan_missing_folder_is_not_found() {
        let t = tempfile::tempdir().unwrap();
        let r = scan_folder(&t.path().join("nope"));
        assert!(matches!(r, Err(MediaError::NotFound(_))));
    }

    #[test]
    fn nearest_existing_walks_up() {
        let t = tempfile::tempdir().unwrap();
        let deep = t.path().join("x").join("y").join("z");
        assert_eq!(nearest_existing(&deep), Some(t.path().to_path_buf()));
        assert_eq!(nearest_existing(t.path()), Some(t.path().to_path_buf()));
    }

    #[test]
    fn transport_streams_are_videos_and_typescript_is_not() {
        let t = tempfile::tempdir().unwrap();
        let write = |name: &str, start: usize, step: usize, len: usize| {
            let mut bytes = vec![b'x'; len];
            (start..len).step_by(step).for_each(|i| bytes[i] = 0x47);
            let p = t.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            entry_for(&p).map(|e| e.kind)
        };
        assert_eq!(write("tv.ts", 0, 188, 300_000), Some(MediaKind::Video));
        assert_eq!(write("camera.MTS", 4, 192, 300_000), Some(MediaKind::Video));
        assert_eq!(write("small.ts", 0, 188, 1_000), None);
        assert_eq!(write("generated.ts", 0, 100_000, 300_000), None);
        assert_eq!(write("disc.m2ts", 4, 192, 1_000), Some(MediaKind::Video));
    }

    #[test]
    fn entry_for_file() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("P.PNG");
        fs::write(&p, b"abc").unwrap();
        let e = entry_for(&p).unwrap();
        assert_eq!((e.kind, e.ext.as_str(), e.size, e.name.as_str()), (MediaKind::Image, "png", 3, "P.PNG"));
        assert!(entry_for(&t.path().join("gone.png")).is_none());
        assert!(entry_for(&t.path().join("n.txt")).is_none());
    }
}
