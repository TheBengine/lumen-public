//! Cover art of a sound: the embedded front cover at full size (lofty), else the folder's
//! `cover`/`folder`/`front`/`albumart*` picture, shrunk to the size asked for. Served by the
//! `cover/<path>?edge=` media route and used for sound thumbnails.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fast_image_resize::FilterType;
use image::RgbaImage;
use lru::LruCache;

use crate::error::MediaError;

const EDGE_MIN: u32 = 64;
const EDGE_MAX: u32 = 2048;
/// Covers kept as JPEG (about 100–300 KB each).
const CACHE: usize = 48;
const QUALITY: u8 = 90;
const BG: [u8; 3] = [0x0e, 0x0e, 0x0f];
const FOLDER_NAMES: [&str; 4] = ["cover", "folder", "front", "albumart"];
const FOLDER_EXTS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];
/// Folders whose cover pictures are remembered (a thumbnail of every sound asks).
const FOLDERS_KEPT: usize = 256;

type FolderCovers = (Option<std::time::SystemTime>, Arc<Vec<PathBuf>>);

fn folder_cache() -> &'static Mutex<LruCache<PathBuf, FolderCovers>> {
    static CELL: std::sync::OnceLock<Mutex<LruCache<PathBuf, FolderCovers>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(FOLDERS_KEPT).unwrap_or(NonZeroUsize::MIN))))
}

/// Picture files next to a sound that are its album cover, largest first. The folder is listed
/// once and again only after a file in it was added, removed or renamed (its modified time).
pub fn folder_covers(sound: &Path) -> Arc<Vec<PathBuf>> {
    let Some(dir) = sound.parent() else { return Arc::new(Vec::new()) };
    let stamp = match std::fs::metadata(dir).and_then(|m| m.modified()) {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("lumen: no modified time of {} for its cover: {e}", dir.display());
            None
        }
    };
    if let Some((seen, found)) = crate::commands::lock(folder_cache()).get(dir) {
        if stamp.is_some() && *seen == stamp {
            return found.clone();
        }
    }
    let found = Arc::new(list_covers(dir));
    crate::commands::lock(folder_cache()).put(dir.to_path_buf(), (stamp, found.clone()));
    found
}

fn list_covers(dir: &Path) -> Vec<PathBuf> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            eprintln!("lumen: could not list {} for a cover: {e}", dir.display());
            return Vec::new();
        }
    };
    let mut found: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            let stem = p.file_stem()?.to_str()?.to_ascii_lowercase();
            let named = FOLDER_NAMES.iter().any(|n| if *n == "albumart" { stem.starts_with(n) } else { stem == *n });
            (named && FOLDER_EXTS.contains(&ext.as_str())).then(|| (e.metadata().map(|m| m.len()).unwrap_or(0), p))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().map(|(_, p)| p).collect()
}

fn decode(bytes: &[u8], what: &dyn std::fmt::Display) -> Option<RgbaImage> {
    match image::load_from_memory(bytes) {
        Ok(img) => Some(img.into_rgba8()),
        Err(e) => {
            eprintln!("lumen: the cover in {what} can't be read: {e}");
            None
        }
    }
}

/// The cover at most `edge` px on its long side; `NotFound` when the sound has none.
pub fn cover_image(sound: &Path, edge: u32) -> Result<RgbaImage, MediaError> {
    let embedded = match super::tags::embedded_cover(sound) {
        Ok(found) => found.and_then(|bytes| decode(&bytes, &sound.display())),
        Err(e) => {
            eprintln!("lumen: no embedded cover read from {}: {e}", sound.display());
            None
        }
    };
    let img = match embedded {
        Some(img) => img,
        None => folder_covers(sound)
            .iter()
            // A cover image kept online is not downloaded for a tile.
            .filter(|p| !crate::cloud::path_online_only(p))
            .find_map(|p| std::fs::read(p).map_err(|e| eprintln!("lumen: could not read {}: {e}", p.display())).ok().and_then(|b| decode(&b, &p.display())))
            .ok_or_else(|| MediaError::NotFound("this sound has no cover".into()))?,
    };
    crate::decode::shrink_to_fit(img, edge.clamp(EDGE_MIN, EDGE_MAX), FilterType::Lanczos3)
}

type Key = (PathBuf, u64, i64, u32);

fn cache() -> &'static Mutex<LruCache<Key, Arc<Vec<u8>>>> {
    static CACHE_CELL: std::sync::OnceLock<Mutex<LruCache<Key, Arc<Vec<u8>>>>> = std::sync::OnceLock::new();
    CACHE_CELL.get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(CACHE).unwrap_or(NonZeroUsize::MIN))))
}

/// The cover as JPEG bytes, cached by file version and size.
pub fn cover_jpeg(sound: &Path, edge: u32) -> Result<Arc<Vec<u8>>, MediaError> {
    let md = std::fs::metadata(sound)?;
    let edge = edge.clamp(EDGE_MIN, EDGE_MAX);
    let key = (sound.to_path_buf(), md.len(), crate::scan::modified_ms(&md), edge);
    if let Some(hit) = crate::commands::lock(cache()).get(&key) {
        return Ok(hit.clone());
    }
    let bytes = Arc::new(crate::decode::encode_jpeg(&cover_image(sound, edge)?, QUALITY, BG));
    crate::commands::lock(cache()).put(key, bytes.clone());
    Ok(bytes)
}

/// `?edge=` of a cover request (the box size times the device pixel ratio).
pub fn parse_edge(query: Option<&str>) -> u32 {
    query
        .and_then(|q| q.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == "edge").and_then(|(_, v)| v.parse::<u32>().ok()))
        .unwrap_or(640)
        .clamp(EDGE_MIN, EDGE_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_folder_covers_largest_first() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path().join("01 Song.flac");
        std::fs::write(&song, b"x").unwrap();
        std::fs::write(dir.path().join("Folder.JPG"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.path().join("cover.png"), vec![0u8; 50]).unwrap();
        std::fs::write(dir.path().join("AlbumArtSmall.jpg"), vec![0u8; 5]).unwrap();
        std::fs::write(dir.path().join("covers.jpg"), vec![0u8; 500]).unwrap();
        std::fs::write(dir.path().join("cover.txt"), vec![0u8; 500]).unwrap();
        let names = |song: &Path| -> Vec<String> { folder_covers(song).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect() };
        assert_eq!(names(&song), ["cover.png", "Folder.JPG", "AlbumArtSmall.jpg"]);
        // Asked again for another sound of the folder: the same list, not listed again.
        let again = dir.path().join("02 Song.flac");
        assert!(Arc::ptr_eq(&folder_covers(&song), &folder_covers(&again)));
        // A picture added to the folder is found.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.path().join("front.webp"), vec![0u8; 1000]).unwrap();
        assert_eq!(names(&song)[0], "front.webp");
    }

    #[test]
    fn folder_cover_is_shrunk_and_missing_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path().join("a.wav");
        crate::audio::tests::sine_wav(&song, 8_000, 1, crate::audio::encode::WavSamples::Int16, 0.1);
        assert!(matches!(cover_image(&song, 300), Err(MediaError::NotFound(_))));
        image::RgbaImage::from_pixel(1000, 800, image::Rgba([200, 10, 10, 255])).save(dir.path().join("cover.png")).unwrap();
        let img = cover_image(&song, 300).unwrap();
        assert_eq!(img.dimensions(), (300, 240));
        assert!(!cover_jpeg(&song, 300).unwrap().is_empty());
        assert_eq!(parse_edge(Some("edge=99999")), EDGE_MAX);
    }
}
