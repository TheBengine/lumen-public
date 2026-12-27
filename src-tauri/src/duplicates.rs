//! Finding duplicate photos: exact copies (same bytes) and look-alikes (the same picture saved
//! again, resized or lightly edited), compared by a 64-bit difference hash. No Tauri dependency.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::Serialize;
use xxhash_rust::xxh3::Xxh3;

use crate::decode::decode_thumbnail;
use crate::scan::{scan_folder, Entry, MediaKind};
use crate::thumbs::ThumbCache;
use crate::transcode::TranscodeError;

/// Look-alikes differ in at most this many of the 256 hash bits. Measured on real photos and
/// screenshots: copies that were resized or re-saved are 0-5 apart; different screenshots of the
/// same app, or a burst of shots, 7 or more.
pub const SIMILAR_BITS: u32 = 6;
/// Folders deeper than this are not searched.
const MAX_DEPTH: usize = 32;
/// Photos compared at most (the comparison is quadratic).
const MAX_FILES: usize = 40_000;
/// Aspect ratios must agree this closely (a crop is a different picture).
const ASPECT_TOLERANCE: f64 = 0.06;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DupFile {
    pub path: String,
    pub name: String,
    pub folder: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub modified_ms: i64,
    /// Byte for byte the same as the group's best file (always false for the best itself).
    pub identical: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DupGroup {
    /// Every file is byte for byte the same.
    pub exact: bool,
    /// Best first: most pixels, then the largest file, then the oldest.
    pub files: Vec<DupFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DupReport {
    pub groups: Vec<DupGroup>,
    /// Photos looked at.
    pub scanned: usize,
    /// More photos than could be compared: only the first `scanned` were.
    pub capped: bool,
    /// Photos left out because they are only in the cloud: comparing them would download them.
    pub online: usize,
}

/// What `collect_photos` found.
pub(crate) struct Photos {
    pub files: Vec<Entry>,
    pub capped: bool,
    pub online: usize,
}

/// Photos in `root` (and its subfolders with `recursive`), as the folder listing shows them;
/// online-only ones are only counted.
pub(crate) fn collect_photos(root: &Path, recursive: bool, cancel: &AtomicBool) -> Result<Photos, TranscodeError> {
    let mut out = Vec::new();
    let mut online = 0;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscodeError::Cancelled);
        }
        let listing = match scan_folder(&dir) {
            Ok(l) => l,
            Err(e) if dir != root => {
                eprintln!("lumen: skipping {}: {e}", dir.display());
                continue;
            }
            Err(e) => return Err(TranscodeError::Failed(e)),
        };
        let (away, here): (Vec<Entry>, Vec<Entry>) = listing.files.into_iter().filter(|e| e.kind == MediaKind::Image).partition(|e| e.online);
        online += away.len();
        out.extend(here);
        if out.len() > MAX_FILES {
            out.truncate(MAX_FILES);
            return Ok(Photos { files: out, capped: true, online });
        }
        if recursive && depth < MAX_DEPTH {
            stack.extend(listing.folders.into_iter().map(|f| (PathBuf::from(f.path), depth + 1)));
        }
    }
    Ok(Photos { files: out, capped: false, online })
}

/// A 256-bit picture fingerprint.
pub type Hash = [u64; 4];

/// The difference hash of a picture: shrunk to 17 x 16 grey, one bit per neighbour pair (is the
/// left one brighter?). Robust to resizing, recompression and small colour changes.
pub fn dhash(img: &image::RgbaImage) -> Hash {
    let grey = image::imageops::grayscale(img);
    let small = image::imageops::resize(&grey, 17, 16, image::imageops::FilterType::Triangle);
    let mut h = [0u64; 4];
    for y in 0..16u32 {
        for x in 0..16u32 {
            let bit = (y * 16 + x) as usize;
            if small.get_pixel(x, y)[0] > small.get_pixel(x + 1, y)[0] {
                h[bit / 64] |= 1 << (bit % 64);
            }
        }
    }
    h
}

pub fn distance(a: &Hash, b: &Hash) -> u32 {
    a.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum()
}

struct Fingerprint {
    hash: Hash,
    /// Width / height of the picture as displayed.
    aspect: f64,
    width: u32,
    height: u32,
}

/// Fingerprint from the cached grid thumbnail when there is one, else from a small decode.
fn fingerprint(cache: &ThumbCache, path: &Path) -> Option<Fingerprint> {
    let small = cache
        .get(path)
        .and_then(|b| image::load_from_memory_with_format(&b, image::ImageFormat::Jpeg).ok())
        .map(|i| i.into_rgba8())
        .or_else(|| {
            crate::disk::read_ahead(path, crate::disk::Urgency::Background);
            decode_thumbnail(path, 128).map_err(|e| eprintln!("lumen: duplicates: {}: {e}", path.display())).ok()
        })?;
    let (tw, th) = small.dimensions();
    let (width, height) = match crate::edit::export::header_size(path) {
        // The header is before EXIF rotation: match it to the thumbnail's orientation.
        Some((w, h)) if (w >= h) == (tw >= th) => (w, h),
        Some((w, h)) => (h, w),
        None => (tw, th),
    };
    Some(Fingerprint { hash: dhash(&small), aspect: tw as f64 / th.max(1) as f64, width, height })
}

/// xxh3 of a file's bytes.
fn content_hash(path: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            return Some(h.digest());
        }
        h.update(&buf[..n]);
    }
}

/// Groups of indices that look alike. Every member is within [`SIMILAR_BITS`] (and the aspect
/// tolerance) of its group's first photo, so a series of slowly changing shots never chains into
/// one group.
pub(crate) fn similar_groups(prints: &[(Hash, f64)]) -> Vec<Vec<usize>> {
    let n = prints.len();
    let mut taken = vec![false; n];
    let mut out = Vec::new();
    for i in 0..n {
        if taken[i] {
            continue;
        }
        let (hi, ai) = &prints[i];
        let mut group = vec![i];
        for j in i + 1..n {
            let (hj, aj) = &prints[j];
            if !taken[j] && distance(hi, hj) <= SIMILAR_BITS && (ai / aj - 1.0).abs() <= ASPECT_TOLERANCE {
                group.push(j);
            }
        }
        if group.len() > 1 {
            group.iter().for_each(|&k| taken[k] = true);
            out.push(group);
        }
    }
    out
}

/// Fingerprints every file on `threads` threads. The result has one entry per file, at the
/// file's own index: a file whose fingerprint failed (or panicked) is `None`, so a broken file
/// can never shift another file's fingerprint onto the wrong photo.
fn fingerprint_all(
    files: &[Entry],
    threads: usize,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
    print: &(dyn Fn(&Entry) -> Option<Fingerprint> + Sync),
) -> Vec<Option<Fingerprint>> {
    let total = files.len();
    let done = AtomicUsize::new(0);
    let mut prints: Vec<Option<Fingerprint>> = (0..total).map(|_| None).collect();
    let chunk = total.div_ceil(threads.max(1)).max(1);
    std::thread::scope(|s| {
        for (out, part) in prints.chunks_mut(chunk).zip(files.chunks(chunk)) {
            let done = &done;
            s.spawn(move || {
                for (slot, e) in out.iter_mut().zip(part) {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    *slot = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| print(e))) {
                        Ok(f) => f,
                        Err(_) => {
                            eprintln!("lumen: duplicates: fingerprinting {} panicked; leaving it out", e.path);
                            None
                        }
                    };
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(25) || n == total {
                        progress(n, total);
                    }
                }
            });
        }
    });
    prints
}

/// Finds duplicate photos under `root`. `progress(done, total)` while fingerprinting.
pub fn find_duplicates(
    root: &Path,
    recursive: bool,
    cache: &ThumbCache,
    threads: usize,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<DupReport, TranscodeError> {
    let Photos { files, capped, online } = collect_photos(root, recursive, cancel)?;
    let total = files.len();
    let prints = fingerprint_all(&files, threads, cancel, progress, &|e: &Entry| fingerprint(cache, Path::new(&e.path)));
    if cancel.load(Ordering::Relaxed) {
        return Err(TranscodeError::Cancelled);
    }
    // Index files with a fingerprint.
    let known: Vec<usize> = (0..prints.len()).filter(|&i| prints[i].is_some()).collect();
    let keyed: Vec<(Hash, f64)> = known.iter().map(|&i| prints[i].as_ref().map(|f| (f.hash, f.aspect)).unwrap_or(([0; 4], 1.0))).collect();
    let mut groups = Vec::new();
    for g in similar_groups(&keyed) {
        let members: Vec<usize> = g.into_iter().map(|k| known[k]).collect();
        let dup = |i: usize| {
            let e = &files[i];
            let f = prints[i].as_ref();
            DupFile {
                path: e.path.clone(),
                name: e.name.clone(),
                folder: Path::new(&e.path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                bytes: e.size,
                width: f.map_or(0, |f| f.width),
                height: f.map_or(0, |f| f.height),
                modified_ms: e.modified_ms,
                identical: false,
            }
        };
        let mut list: Vec<DupFile> = members.iter().map(|&i| dup(i)).collect();
        list.sort_by(|a, b| {
            (b.width as u64 * b.height as u64)
                .cmp(&(a.width as u64 * a.height as u64))
                .then(b.bytes.cmp(&a.bytes))
                .then(a.modified_ms.cmp(&b.modified_ms))
                .then(a.path.cmp(&b.path))
        });
        // Byte-identical to the best: only files of the same size are read and hashed.
        let best_hash = content_hash(Path::new(&list[0].path));
        let best_bytes = list[0].bytes;
        for f in list.iter_mut().skip(1) {
            f.identical = f.bytes == best_bytes && best_hash.is_some() && content_hash(Path::new(&f.path)) == best_hash;
        }
        let exact = list.iter().skip(1).all(|f| f.identical);
        groups.push(DupGroup { exact, files: list });
    }
    // Exact copies first, then by how much space the extras take.
    groups.sort_by_key(|g| (!g.exact, std::cmp::Reverse(g.files.iter().skip(1).map(|f| f.bytes).sum::<u64>())));
    Ok(DupReport { groups, scanned: total, capped, online })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(w: u32, h: u32, seed: u32) -> image::RgbImage {
        // Photo-like: smooth gradients and large blocks (no pixel-level pattern).
        image::RgbImage::from_fn(w, h, |x, y| {
            let blob: u8 = if (x * 4 / w + y * 3 / h + seed).is_multiple_of(2) { 200 } else { 30 };
            image::Rgb([(x * 255 / w) as u8 / 2 + blob / 2, (y * 255 / h) as u8 / 3 + blob / 2, 255 - blob])
        })
    }

    #[test]
    fn dhash_survives_resizing_but_not_a_different_picture() {
        let a = image::DynamicImage::ImageRgb8(photo(400, 300, 1)).into_rgba8();
        let a_small = image::imageops::resize(&a, 133, 100, image::imageops::FilterType::Lanczos3);
        let b = image::DynamicImage::ImageRgb8(photo(400, 300, 2)).into_rgba8();
        assert!(distance(&dhash(&a), &dhash(&a_small)) <= SIMILAR_BITS);
        assert!(distance(&dhash(&a), &dhash(&b)) > SIMILAR_BITS);
    }

    #[test]
    fn grouping_needs_close_hashes_and_aspects() {
        let h = |bits: u64| [bits, 0, 0, 0];
        let prints = [(h(0b1111), 1.5), (h(0b1110), 1.5), (h(u64::MAX), 1.5), (h(0b1111), 0.66)];
        assert_eq!(similar_groups(&prints), vec![vec![0, 1]]);
        // No chaining: 0 ~ 1 and 1 ~ 2, but 0 and 2 are far apart.
        let far = (1u64 << SIMILAR_BITS) - 1;
        let mid = (1u64 << (SIMILAR_BITS / 2 + 1)) - 1;
        let chain = [(h(0), 1.0), (h(mid), 1.0), (h(far | (far << 20)), 1.0)];
        assert_eq!(similar_groups(&chain), vec![vec![0, 1]]);
    }

    #[test]
    fn finds_copies_and_resized_versions_in_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        photo(400, 300, 1).save(dir.path().join("a.png")).unwrap();
        std::fs::copy(dir.path().join("a.png"), sub.join("a copy.png")).unwrap();
        image::imageops::resize(&photo(400, 300, 1), 200, 150, image::imageops::FilterType::Lanczos3)
            .save(dir.path().join("a small.jpg"))
            .unwrap();
        photo(400, 300, 2).save(dir.path().join("other.png")).unwrap();
        let cache = ThumbCache::new(dir.path().join(".cache"));
        let none = AtomicBool::new(false);
        let r = find_duplicates(dir.path(), true, &cache, 2, &none, &|_, _| {}).unwrap();
        assert_eq!(r.scanned, 4);
        assert_eq!(r.groups.len(), 1, "{:?}", r.groups);
        let g = &r.groups[0];
        let names: Vec<_> = g.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names.len(), 3);
        assert_eq!(names[2], "a small.jpg"); // fewest pixels last
        assert!(!g.exact);
        assert_eq!(g.files.iter().filter(|f| f.identical).count(), 1, "the copy in sub is identical to the best");
        // Only the folder itself: the copy in "sub" is not seen.
        let flat = find_duplicates(dir.path(), false, &cache, 2, &none, &|_, _| {}).unwrap();
        assert_eq!(flat.groups[0].files.len(), 2);
        // Two byte-identical files are an exact group.
        let dir2 = tempfile::tempdir().unwrap();
        photo(100, 80, 3).save(dir2.path().join("x.png")).unwrap();
        std::fs::copy(dir2.path().join("x.png"), dir2.path().join("y.png")).unwrap();
        let r2 = find_duplicates(dir2.path(), false, &cache, 1, &none, &|_, _| {}).unwrap();
        assert!(r2.groups[0].exact);
    }

    #[test]
    fn a_panicking_fingerprint_never_shifts_the_others() {
        let entry = |i: usize| Entry {
            path: format!("C:/p/{i}.jpg"),
            name: format!("{i}.jpg"),
            kind: MediaKind::Image,
            ext: "jpg".into(),
            size: 0,
            modified_ms: 0,
            thumb: false,
            online: false,
            sort_key: String::new(),
        };
        let files: Vec<Entry> = (0..40).map(entry).collect();
        let none = AtomicBool::new(false);
        let print = |e: &Entry| {
            let i: usize = e.path.trim_start_matches("C:/p/").trim_end_matches(".jpg").parse().unwrap();
            if i % 7 == 3 {
                panic!("a broken decoder");
            }
            Some(Fingerprint { hash: [i as u64, 0, 0, 0], aspect: 1.0, width: i as u32, height: 1 })
        };
        let prints = fingerprint_all(&files, 4, &none, &|_, _| {}, &print);
        assert_eq!(prints.len(), 40);
        for (i, p) in prints.iter().enumerate() {
            match p {
                None => assert_eq!(i % 7, 3, "only the panicking files are missing"),
                Some(f) => assert_eq!(f.width as usize, i, "each fingerprint stays with its own file"),
            }
        }
    }
}
