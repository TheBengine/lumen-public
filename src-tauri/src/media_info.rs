//! What a media file contains, for the grid: picture size and date taken of photos (EXIF and
//! the file header), duration and frame size of videos and sound (the Windows property store,
//! which reads only the container's index). Read once per file version and kept in the
//! database, so a tile that scrolls back into view costs nothing.

use crate::commands::{blocking, lock, AppState};
use crate::db::Db;
use crate::error::MediaError;
use crate::scan::{classify, MediaKind};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use tauri::AppHandle;

/// One file's facts. Everything is optional: a photo without EXIF has no `taken_ms`, a sound
/// has no size, a format Windows cannot describe has no duration.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub path: String,
    /// As displayed (EXIF rotation applied).
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// When the photo was taken, as the camera's wall clock read: the EXIF local time written
    /// as if it were UTC (show it with `timeZone: "UTC"`).
    pub taken_ms: Option<i64>,
    pub duration_ms: Option<u64>,
}

/// A file the grid wants described, with the version it knows (from the listing).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InfoRequest {
    pub path: String,
    pub size: u64,
    pub modified_ms: i64,
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `exif::DateTime` as wall-clock milliseconds (see `MediaInfo::taken_ms`); None when the
/// fields are out of range (a camera with an unset clock writes zeros).
fn wall_clock_ms(t: &exif::DateTime) -> Option<i64> {
    let valid = (1..=12).contains(&t.month) && (1..=31).contains(&t.day) && t.hour < 24 && t.minute < 60 && t.second < 61 && t.year >= 1800;
    if !valid {
        return None;
    }
    let days = days_from_civil(t.year as i64, t.month as i64, t.day as i64);
    let secs = days * 86_400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64;
    Some(secs * 1000 + t.nanosecond.map_or(0, |n| (n / 1_000_000) as i64))
}

fn exif_time(exif: &exif::Exif, tag: exif::Tag) -> Option<i64> {
    let field = exif.get_field(tag, exif::In::PRIMARY)?;
    let exif::Value::Ascii(ref parts) = field.value else { return None };
    let mut t = exif::DateTime::from_ascii(parts.first()?).ok()?;
    // Sub-second digits live in their own tag.
    let sub = match tag {
        exif::Tag::DateTimeOriginal => Some(exif::Tag::SubSecTimeOriginal),
        exif::Tag::DateTime => Some(exif::Tag::SubSecTime),
        _ => None,
    };
    if let Some(f) = sub.and_then(|s| exif.get_field(s, exif::In::PRIMARY)) {
        if let exif::Value::Ascii(ref v) = f.value {
            if let Some(bytes) = v.first() {
                if let Err(e) = t.parse_subsec(bytes) {
                    eprintln!("lumen: ignoring an unreadable EXIF sub-second value: {e}");
                }
            }
        }
    }
    wall_clock_ms(&t)
}

/// Date taken and orientation of a photo from its EXIF. Files without EXIF give (None, 1).
fn photo_exif(path: &Path) -> (Option<i64>, u32) {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("lumen: media info: cannot open {}: {e}", path.display());
            return (None, 1);
        }
    };
    match exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)) {
        Ok(exif) => {
            let taken = exif_time(&exif, exif::Tag::DateTimeOriginal).or_else(|| exif_time(&exif, exif::Tag::DateTime));
            let orientation = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY).and_then(|f| f.value.get_uint(0)).unwrap_or(1);
            (taken, orientation)
        }
        Err(exif::Error::NotFound(_)) => (None, 1),
        Err(e) => {
            eprintln!("lumen: media info: EXIF of {} unreadable: {e}", path.display());
            (None, 1)
        }
    }
}

/// Duration and frame size from the Windows property store (the same values Explorer's
/// details pane shows). Works for every container that has a property handler (MP4, MOV, MKV,
/// AVI, WMV, MP3, FLAC, M4A, WMA, ...). Missing values are None.
fn shell_media(path: &Path, video: bool) -> (Option<u64>, Option<u32>, Option<u32>) {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName};
    // System.Media.Duration (100 ns units), System.Video.FrameWidth / FrameHeight.
    const MEDIA: GUID = GUID::from_u128(0x64440490_4c8b_11d1_8b70_080036b11a03);
    const VIDEO: GUID = GUID::from_u128(0x64440491_4c8b_11d1_8b70_080036b11a03);
    let duration = PROPERTYKEY { fmtid: MEDIA, pid: 3 };
    let width = PROPERTYKEY { fmtid: VIDEO, pid: 3 };
    let height = PROPERTYKEY { fmtid: VIDEO, pid: 4 };

    crate::wic::ensure_com();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let item: IShellItem2 = match unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) } {
        Ok(i) => i,
        Err(e) => {
            eprintln!("lumen: media info: shell item for {}: {e}", path.display());
            return (None, None, None);
        }
    };
    // A property the file does not have is an error here; that is simply "unknown".
    let d = unsafe { item.GetUInt64(&duration) }.ok().filter(|v| *v > 0).map(|v| v / 10_000);
    if !video {
        return (d, None, None);
    }
    let w = unsafe { item.GetUInt32(&width) }.ok().filter(|v| *v > 0);
    let h = unsafe { item.GetUInt32(&height) }.ok().filter(|v| *v > 0);
    (d, w, h)
}

/// Reads what `path` contains. Never fails: what cannot be read is None (and logged).
pub fn read_info(path: &Path) -> MediaInfo {
    let mut info = MediaInfo { path: path.to_string_lossy().into_owned(), ..Default::default() };
    match classify(path) {
        Some((MediaKind::Image, _)) => {
            let (taken, orientation) = photo_exif(path);
            info.taken_ms = taken;
            if let Some((w, h)) = crate::edit::export::header_size(path) {
                let (w, h) = if (5..=8).contains(&orientation) { (h, w) } else { (w, h) };
                info.width = Some(w);
                info.height = Some(h);
            }
        }
        Some((kind @ (MediaKind::Video | MediaKind::Audio), _)) => {
            let (d, w, h) = shell_media(path, kind == MediaKind::Video);
            info.duration_ms = d;
            info.width = w;
            info.height = h;
        }
        None => {}
    }
    info
}

impl Db {
    /// The stored info of `path` if it was read from this version of the file.
    pub fn media_info(&self, path: &str, size: u64, modified_ms: i64) -> Result<Option<MediaInfo>, MediaError> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT width, height, taken_ms, duration_ms FROM media_info
                 WHERE path_key = ?1 AND size = ?2 AND modified_ms = ?3",
            )?
            .query_row(params![path.to_lowercase(), size as i64, modified_ms], |r| {
                Ok(MediaInfo {
                    path: path.to_string(),
                    width: r.get(0)?,
                    height: r.get(1)?,
                    taken_ms: r.get(2)?,
                    duration_ms: r.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
                })
            })
            .optional()?;
        Ok(row)
    }

    pub fn put_media_info(&self, rows: &[(MediaInfo, u64, i64)]) -> Result<(), MediaError> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO media_info (path_key, size, modified_ms, width, height, taken_ms, duration_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (i, size, modified_ms) in rows {
                stmt.execute(params![
                    i.path.to_lowercase(),
                    *size as i64,
                    modified_ms,
                    i.width,
                    i.height,
                    i.taken_ms,
                    i.duration_ms.map(|d| d.min(i64::MAX as u64) as i64)
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// Runs `read` over `items` on up to `threads` threads; results keep the input order.
fn read_parallel<T: Sync, R: Send + Default + Clone>(items: &[T], threads: usize, read: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let out: Vec<Mutex<R>> = (0..items.len()).map(|_| Mutex::new(R::default())).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, items.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                *lock(&out[i]) = read(item);
            });
        }
    });
    out.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

/// Stored info where the file version matches, read now (in parallel) for the rest, which is
/// then stored. The database lock is not held while files are read.
pub fn media_info_impl(db: &Mutex<Db>, items: Vec<InfoRequest>) -> Result<Vec<MediaInfo>, MediaError> {
    let mut known: Vec<Option<MediaInfo>> = Vec::with_capacity(items.len());
    {
        let db = lock(db);
        for it in &items {
            known.push(db.media_info(&it.path, it.size, it.modified_ms)?);
        }
    }
    let todo: Vec<&InfoRequest> = items.iter().zip(&known).filter(|(_, k)| k.is_none()).map(|(it, _)| it).collect();
    if !todo.is_empty() {
        // An online-only file is answered without its contents (reading them would download it) and
        // that answer is not stored, so the real one is read once the file is here.
        let read = read_parallel(&todo, crate::edit::available_threads(), |it| {
            let path = Path::new(&it.path);
            if crate::cloud::path_online_only(path) {
                (MediaInfo { path: it.path.clone(), ..Default::default() }, false)
            } else {
                (read_info(path), true)
            }
        });
        let rows: Vec<(MediaInfo, u64, i64)> =
            todo.iter().zip(&read).filter(|(_, (_, known))| *known).map(|(it, (i, _))| (i.clone(), it.size, it.modified_ms)).collect();
        if let Err(e) = lock(db).put_media_info(&rows) {
            // Still answered; it is read again next time.
            eprintln!("lumen: could not store media info: {e}");
        }
        let mut fresh = read.into_iter();
        for k in known.iter_mut().filter(|k| k.is_none()) {
            *k = fresh.next().map(|(i, _)| i);
        }
    }
    Ok(known.into_iter().flatten().collect())
}

/// Size, date taken and duration of grid files (inside the open folder only).
#[tauri::command]
pub async fn media_info(app: AppHandle, items: Vec<InfoRequest>) -> Result<Vec<MediaInfo>, MediaError> {
    blocking(&app, move |_, st: &AppState| {
        let (allowed, denied): (Vec<InfoRequest>, Vec<InfoRequest>) = items.into_iter().partition(|it| st.allow.is_allowed(Path::new(&it.path)));
        if let Some(first) = denied.first() {
            eprintln!("lumen: media info: ignoring {} path(s) outside the open folder (e.g. {})", denied.len(), first.path);
        }
        media_info_impl(&st.db, allowed)
    })
    .await
}

/// A UTC time as the local wall clock, in the terms of `MediaInfo::taken_ms` (local time written
/// as if it were UTC), with the daylight saving rule of that date.
pub fn local_wall_clock_ms(utc_ms: i64) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME counts 100 ns steps from 1601-01-01.
    let ticks = utc_ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
    if ticks < 0 {
        return None;
    }
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    let days = days_from_civil(local.wYear as i64, local.wMonth as i64, local.wDay as i64);
    Some(days * 86_400_000 + local.wHour as i64 * 3_600_000 + local.wMinute as i64 * 60_000 + local.wSecond as i64 * 1000 + local.wMilliseconds as i64)
}

/// The "Date taken" sort key of each item, in order: the EXIF date taken, else the modified
/// time as local wall clock. Unknown files are read in parallel and stored (see `media_info_impl`).
pub fn dates_taken_impl(db: &Mutex<Db>, items: Vec<InfoRequest>) -> Result<Vec<i64>, MediaError> {
    let modified: Vec<i64> = items.iter().map(|i| i.modified_ms).collect();
    let infos = media_info_impl(db, items)?;
    debug_assert_eq!(infos.len(), modified.len());
    Ok(infos
        .iter()
        .zip(modified)
        .map(|(i, m)| i.taken_ms.or_else(|| local_wall_clock_ms(m)).unwrap_or(m))
        .collect())
}

/// Date-taken sort keys of grid files, aligned with `items`. Files outside the open folder are
/// not read; they get their modified time.
#[tauri::command]
pub async fn dates_taken(app: AppHandle, items: Vec<InfoRequest>) -> Result<Vec<i64>, MediaError> {
    blocking(&app, move |_, st: &AppState| {
        let allowed: Vec<bool> = items.iter().map(|it| st.allow.is_allowed(Path::new(&it.path))).collect();
        let fallback: Vec<i64> = items.iter().map(|it| it.modified_ms).collect();
        let denied = allowed.iter().filter(|a| !**a).count();
        if denied > 0 {
            eprintln!("lumen: dates taken: ignoring {denied} path(s) outside the open folder");
        }
        let mut read = dates_taken_impl(&st.db, items.into_iter().zip(&allowed).filter(|(_, a)| **a).map(|(it, _)| it).collect())?.into_iter();
        Ok(allowed.iter().zip(fallback).map(|(a, m)| if *a { read.next().unwrap_or(m) } else { m }).collect())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_taken_prefer_exif_and_fall_back_to_local_modified_time() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        jpeg_with_exif(&photo, 40, 30);
        let plain = dir.path().join("b.png");
        image::RgbImage::new(4, 4).save(&plain).unwrap();
        let db = Mutex::new(Db::open_in_memory().unwrap());
        let modified = 1_700_000_000_000;
        let req = |p: &Path| InfoRequest { path: p.to_string_lossy().into_owned(), size: std::fs::metadata(p).unwrap().len(), modified_ms: modified };
        let got = dates_taken_impl(&db, vec![req(&plain), req(&photo)]).unwrap();
        assert_eq!(got[0], local_wall_clock_ms(modified).unwrap());
        assert_eq!(got[1], read_info(&photo).taken_ms.unwrap());
        // Asked again, the stored rows answer (same result).
        assert_eq!(dates_taken_impl(&db, vec![req(&plain), req(&photo)]).unwrap(), got);
    }

    #[test]
    fn local_wall_clock_is_within_a_day_of_utc() {
        let utc = 1_700_000_000_000;
        let local = local_wall_clock_ms(utc).unwrap();
        assert!((local - utc).abs() <= 14 * 3_600_000, "{local} vs {utc}");
        assert_eq!(local % 1000, utc % 1000);
        assert_eq!(local_wall_clock_ms(-20_000_000_000_000), None);
    }

    #[test]
    fn civil_dates_become_wall_clock_ms() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        let t = exif::DateTime::from_ascii(b"2024:03:11 14:03:05").unwrap();
        // 2024-03-11T14:03:05Z
        assert_eq!(wall_clock_ms(&t), Some(1_710_165_785_000));
        let zero = exif::DateTime { year: 0, month: 0, day: 0, hour: 0, minute: 0, second: 0, nanosecond: None, offset: None };
        assert_eq!(wall_clock_ms(&zero), None);
    }

    /// A JPEG with an EXIF block holding DateTimeOriginal and Orientation 6 (rotated).
    fn jpeg_with_exif(path: &Path, w: u32, h: u32) {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([90, 90, 90]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&img).unwrap();
        // Little-endian TIFF: IFD0 { Orientation=6, ExifIFDPointer } -> Exif IFD { DateTimeOriginal }.
        let mut tiff: Vec<u8> = b"II*\0".to_vec();
        tiff.extend(8u32.to_le_bytes());
        let ifd0_entries = 2u16;
        let ifd0_size = 2 + 12 * ifd0_entries as u32 + 4;
        let exif_ifd = 8 + ifd0_size;
        tiff.extend(ifd0_entries.to_le_bytes());
        tiff.extend([0x12, 0x01, 3, 0]); // Orientation, SHORT
        tiff.extend(1u32.to_le_bytes());
        tiff.extend([6, 0, 0, 0]);
        tiff.extend([0x69, 0x87, 4, 0]); // ExifIFDPointer, LONG
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(exif_ifd.to_le_bytes());
        tiff.extend(0u32.to_le_bytes());
        let date_at = exif_ifd + 2 + 12 + 4;
        tiff.extend(1u16.to_le_bytes());
        tiff.extend([0x03, 0x90, 2, 0]); // DateTimeOriginal, ASCII
        tiff.extend(20u32.to_le_bytes());
        tiff.extend(date_at.to_le_bytes());
        tiff.extend(0u32.to_le_bytes());
        tiff.extend(b"2021:07:04 09:30:00\0");
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend(((app1.len() + 2) as u16).to_be_bytes());
        out.extend(app1);
        out.extend(&jpeg[2..]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn photos_give_their_date_and_displayed_size() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        jpeg_with_exif(&p, 40, 20);
        let i = read_info(&p);
        assert_eq!((i.width, i.height), (Some(20), Some(40)), "orientation 6 swaps the sides");
        let t = exif::DateTime::from_ascii(b"2021:07:04 09:30:00").unwrap();
        assert_eq!(i.taken_ms, wall_clock_ms(&t));
        assert_eq!(i.duration_ms, None);
        let plain = dir.path().join("b.png");
        image::RgbImage::from_pixel(7, 5, image::Rgb([1, 1, 1])).save(&plain).unwrap();
        let i = read_info(&plain);
        assert_eq!((i.width, i.height, i.taken_ms), (Some(7), Some(5), None));
    }

    #[test]
    fn info_is_stored_per_file_version() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        image::RgbImage::from_pixel(3, 2, image::Rgb([1, 1, 1])).save(&p).unwrap();
        let db = Mutex::new(Db::open_in_memory().unwrap());
        let ps = p.to_string_lossy().into_owned();
        let req = |size| InfoRequest { path: ps.clone(), size, modified_ms: 5 };
        let got = media_info_impl(&db, vec![req(10)]).unwrap();
        assert_eq!((got[0].width, got[0].height), (Some(3), Some(2)));
        // Stored: answered from the database even after the file is gone.
        std::fs::remove_file(&p).unwrap();
        let again = media_info_impl(&db, vec![req(10)]).unwrap();
        assert_eq!(again, got);
        // Another version of the file is read again (and now has nothing to say).
        let changed = media_info_impl(&db, vec![req(11)]).unwrap();
        assert_eq!((changed[0].width, changed[0].path.as_str()), (None, ps.as_str()));
        assert_eq!(lock(&db).media_info(&ps.to_uppercase(), 11, 5).unwrap().map(|i| i.width), Some(None));
    }

    #[test]
    fn parallel_reads_keep_their_order() {
        let items: Vec<u32> = (0..100).collect();
        assert_eq!(read_parallel(&items, 7, |i| i * 2), (0..100).map(|i| i * 2).collect::<Vec<_>>());
        assert!(read_parallel::<u32, u32>(&[], 4, |i| *i).is_empty());
    }

    #[test]
    fn sound_duration_comes_from_the_property_store() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("two seconds.wav");
        let (rate, secs) = (8000u32, 2u32);
        let data = vec![0u8; (rate * secs * 2) as usize];
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        std::fs::write(&p, wav).unwrap();
        let d = read_info(&p).duration_ms.expect("Windows describes WAV files");
        assert!((1990..=2010).contains(&d), "{d} ms");
    }

    #[test]
    fn sound_without_a_property_handler_has_no_duration() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("noise.mp3");
        std::fs::write(&p, b"not really an mp3").unwrap();
        let i = read_info(&p);
        assert_eq!((i.duration_ms, i.width), (None, None));
    }

    #[test]
    fn info_serializes_camel_case() {
        let v = serde_json::to_value(MediaInfo { path: "p".into(), duration_ms: Some(5), ..Default::default() }).unwrap();
        assert_eq!(v["durationMs"], 5);
        assert!(v["takenMs"].is_null());
    }
}
