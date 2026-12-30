//! Video and audio thumbnails from the Windows shell: the same picture Explorer shows (a video
//! frame, or an album cover). No Tauri dependency.

use crate::decode::shrink_to_fit;
use crate::error::MediaError;
use crate::wic::ensure_com;
use fast_image_resize::FilterType;
use image::RgbaImage;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{E_FAIL, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, IThumbnailCache, LocalThumbnailCache, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_INCACHEONLY, SIIGBF_THUMBNAILONLY,
    WTS_EXTRACT, WTS_EXTRACTDONOTCACHE,
};

const HR_FILE_NOT_FOUND: i32 = 0x80070002u32 as i32;
const HR_PATH_NOT_FOUND: i32 = 0x80070003u32 as i32;
const HR_ACCESS_DENIED: i32 = 0x80070005u32 as i32;

/// The shell's thumbnail for `path`, long edge at most `edge`.
///
/// Only real thumbnails are returned (never the file-type icon); a file without one, such as an
/// audio file with no embedded cover, fails with `Unsupported` so the grid keeps its icon.
///
/// Windows is asked not to keep a picture it makes for this in its own (readable) thumbnail store;
/// one it already has there is used.
pub fn shell_thumbnail(path: &Path, edge: u32) -> Result<RgbaImage, MediaError> {
    ensure_com();
    let item: IShellItem = shell_item(path)?;
    let mut shared = None;
    let hbm = unsafe {
        CoCreateInstance::<_, IThumbnailCache>(&LocalThumbnailCache, None, CLSCTX_INPROC_SERVER)
            .and_then(|cache| cache.GetThumbnail(&item, edge, WTS_EXTRACT | WTS_EXTRACTDONOTCACHE, Some(&mut shared), None, None))
            .and_then(|()| shared.ok_or_else(|| windows::core::Error::from(E_FAIL)))
            .and_then(|bitmap| bitmap.Detach())
    }
    .map_err(|e| map_error(e, path))?;
    let bitmap = OwnedBitmap(hbm);
    shrink_to_fit(bitmap_to_rgba(bitmap.0)?, edge, FilterType::Bilinear)
}

fn shell_item<T: windows::core::Interface>(path: &Path) -> Result<T, MediaError> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.map_err(|e| map_error(e, path))
}

/// The thumbnail Windows already keeps for `path` in its own cache. The file itself is never
/// opened, so an online-only file stays online; fails with `Unsupported` when there is none.
pub fn cached_shell_thumbnail(path: &Path, edge: u32) -> Result<RgbaImage, MediaError> {
    ask_shell(path, edge, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_INCACHEONLY)
}

fn ask_shell(path: &Path, edge: u32, flags: SIIGBF) -> Result<RgbaImage, MediaError> {
    ensure_com();
    let factory: IShellItemImageFactory = shell_item(path)?;
    let side = edge.min(i32::MAX as u32) as i32;
    let hbm = unsafe { factory.GetImage(SIZE { cx: side, cy: side }, flags) }
        .map_err(|e| map_error(e, path))?;
    let bitmap = OwnedBitmap(hbm);
    let img = bitmap_to_rgba(bitmap.0)?;
    shrink_to_fit(img, edge, FilterType::Bilinear)
}

fn map_error(e: windows::core::Error, path: &Path) -> MediaError {
    let hr = e.code().0;
    let what = format!("shell thumbnail for {}: HRESULT 0x{:08X}", path.display(), hr as u32);
    match hr {
        HR_FILE_NOT_FOUND | HR_PATH_NOT_FOUND => MediaError::NotFound(what),
        HR_ACCESS_DENIED => MediaError::AccessDenied(what),
        // No thumbnail handler or extraction failed: there is simply no picture for this file.
        _ => MediaError::Unsupported(what),
    }
}

/// Deletes the GDI bitmap when dropped.
struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 .0));
        }
    }
}

/// Copies a 32-bit shell bitmap into RGBA. The shell hands out premultiplied BGRA; bitmaps
/// without an alpha channel report alpha 0 everywhere and are treated as opaque.
fn bitmap_to_rgba(hbm: HBITMAP) -> Result<RgbaImage, MediaError> {
    let mut info = BITMAP::default();
    let got = unsafe {
        GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _))
    };
    if got == 0 || info.bmWidth <= 0 || info.bmHeight == 0 {
        return Err(MediaError::Decode("shell thumbnail: unreadable bitmap".into()));
    }
    let (w, h) = (info.bmWidth as u32, info.bmHeight.unsigned_abs());
    crate::decode::check_dimensions(w as u64, h as u64)?;

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; w as usize * h as usize * 4];
    let lines = unsafe {
        let dc = CreateCompatibleDC(None);
        let n = GetDIBits(dc, hbm, 0, h, Some(bgra.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        n
    };
    if lines != h as i32 {
        return Err(MediaError::Decode(format!("shell thumbnail: copied {lines} of {h} rows")));
    }
    Ok(bgra_to_rgba(w, h, bgra))
}

fn bgra_to_rgba(w: u32, h: u32, mut px: Vec<u8>) -> RgbaImage {
    let has_alpha = px.chunks_exact(4).any(|p| p[3] != 0);
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
        if !has_alpha {
            p[3] = 255;
        } else if p[3] != 0 && p[3] != 255 {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    RgbaImage::from_raw(w, h, px).expect("buffer matches dimensions")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lumen-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn opaque_bitmaps_without_alpha_become_opaque() {
        let img = bgra_to_rgba(2, 1, vec![10, 20, 30, 0, 40, 50, 60, 0]);
        assert_eq!(img.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [60, 50, 40, 255]);
    }

    #[test]
    fn premultiplied_alpha_is_undone() {
        // Half-transparent white, premultiplied: 128,128,128 at alpha 128.
        let img = bgra_to_rgba(2, 1, vec![128, 128, 128, 128, 0, 0, 255, 255]);
        assert_eq!(img.get_pixel(0, 0).0, [255, 255, 255, 128]);
        assert_eq!(img.get_pixel(1, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn image_file_gets_a_shell_thumbnail_within_edge() {
        let path = temp("photo.png");
        image::RgbaImage::from_fn(640, 480, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255]))
            .save(&path)
            .unwrap();
        let thumb = shell_thumbnail(&path, 256).expect("Windows has a PNG thumbnail handler");
        assert!(thumb.width().max(thumb.height()) <= 256, "{:?}", thumb.dimensions());
        assert!(thumb.width() > 0 && thumb.height() > 0);
    }

    #[test]
    fn the_cached_thumbnail_is_only_ever_one_windows_made_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        image::RgbaImage::from_fn(1200, 900, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255])).save(&path).unwrap();
        assert!(matches!(cached_shell_thumbnail(&path, 480), Err(MediaError::Unsupported(_))), "nothing is made for the asking");
        // Lumen's own asking leaves nothing behind in Windows' store.
        assert!(shell_thumbnail(&path, 480).unwrap().width() >= 256);
        assert!(matches!(cached_shell_thumbnail(&path, 480), Err(MediaError::Unsupported(_))), "Windows kept the picture");
        // What Explorer does.
        ask_shell(&path, 480, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).unwrap();
        assert!(cached_shell_thumbnail(&path, 480).unwrap().width() >= 256);
    }

    #[test]
    fn file_without_thumbnail_is_unsupported_not_an_icon() {
        let path = temp("notes.txt");
        std::fs::write(&path, "hello").unwrap();
        match shell_thumbnail(&path, 256) {
            Err(MediaError::Unsupported(_)) => {}
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn windows_sample_video_gets_a_frame() {
        // Ships with Windows 11 (HDR calibration clip). Skipped where it doesn't exist.
        let path = Path::new(
            r"C:\Windows\SystemResources\Windows.UI.SettingsAppThreshold\SystemSettings\Assets\SDRSample.mkv",
        );
        if !path.is_file() {
            eprintln!("skipped: {} not present", path.display());
            return;
        }
        let thumb = shell_thumbnail(path, 256).expect("Windows can thumbnail its own sample video");
        assert!(thumb.width().max(thumb.height()) <= 256);
        let first = thumb.get_pixel(0, 0).0;
        assert!(thumb.pixels().any(|p| p.0 != first), "a video frame is not a flat colour");
    }

    #[test]
    fn missing_file_is_not_found() {
        let path = temp("does-not-exist.mp4");
        assert!(matches!(shell_thumbnail(&path, 256), Err(MediaError::NotFound(_))));
    }
}
