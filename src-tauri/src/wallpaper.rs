//! "Set as desktop background": Windows shows JPEG, PNG and BMP files itself; anything else (HEIC,
//! JXL, WebP, AVIF, RAW, TIFF, a JPEG that is turned by its EXIF orientation) is decoded upright
//! and written as a JPEG in `%LOCALAPPDATA%\Lumen\wallpaper`, and that file is set. The fit mode is
//! left to Windows' own setting.

use std::path::{Path, PathBuf};

use crate::error::MediaError;

/// Long edge of a converted background (8K screens; larger is never shown).
const MAX_EDGE: u32 = 7680;
const QUALITY: u8 = 95;
const PREFIX: &str = "wallpaper-";

/// The file Windows should show for `path`: the file itself when Windows reads it as it is shown,
/// else an upright JPEG made in `dir` (older ones there are removed).
pub(crate) fn wallpaper_file(path: &Path, dir: &Path) -> Result<PathBuf, MediaError> {
    let format = crate::image_header::format_of(path)?;
    let as_is = match format {
        "png" | "bmp" => true,
        "jpg" => crate::decode::file_orientation(path) == 1,
        _ => false,
    };
    // The content decides: a WebP called .jpg is converted too.
    let named_right = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| matches!((format, e.as_str()), ("jpg", "jpg" | "jpeg" | "jpe" | "jfif") | ("png", "png") | ("bmp", "bmp")));
    if as_is && named_right {
        return Ok(path.to_path_buf());
    }
    let (img, _) = crate::decode::decode_full(path)?;
    let img = crate::decode::shrink_to_fit(img, MAX_EDGE, fast_image_resize::FilterType::Lanczos3)?;
    let jpeg = crate::decode::encode_jpeg(&img, QUALITY, [0, 0, 0]);
    std::fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let out = dir.join(format!("{PREFIX}{stamp}.jpg"));
    // Windows keeps its own copy once set, so only the newest file is kept.
    for old in std::fs::read_dir(dir)?.flatten() {
        let name = old.file_name().to_string_lossy().to_string();
        if name.starts_with(PREFIX) && old.path() != out {
            if let Err(e) = std::fs::remove_file(old.path()) {
                eprintln!("lumen: could not remove the old background {}: {e}", old.path().display());
            }
        }
    }
    std::fs::write(&out, jpeg)?;
    Ok(out)
}

/// Shows `file` as the background on every screen.
#[cfg(windows)]
pub(crate) fn set_desktop_wallpaper(file: &Path) -> Result<(), MediaError> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    crate::wic::ensure_com();
    let err = |e: windows::core::Error| MediaError::Io(format!("set desktop background: {e}"));
    unsafe {
        let wp: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).map_err(err)?;
        wp.SetWallpaper(PCWSTR::null(), &HSTRING::from(file.as_os_str())).map_err(err)
    }
}

#[cfg(not(windows))]
pub(crate) fn set_desktop_wallpaper(_file: &Path) -> Result<(), MediaError> {
    Err(MediaError::Unsupported("desktop backgrounds are set on Windows only".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_formats_are_used_as_they_are_others_converted_upright() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("wallpaper");
        let png = dir.path().join("a.png");
        image::RgbaImage::new(8, 4).save(&png).unwrap();
        assert_eq!(wallpaper_file(&png, &out).unwrap(), png);
        // A WebP is converted; the newest conversion is the only one kept.
        let webp = dir.path().join("b.webp");
        image::RgbaImage::new(8, 4).save(&webp).unwrap();
        let first = wallpaper_file(&webp, &out).unwrap();
        assert!(first.starts_with(&out) && first.extension().unwrap() == "jpg");
        std::thread::sleep(std::time::Duration::from_millis(5));
        let second = wallpaper_file(&webp, &out).unwrap();
        assert!(second.exists() && !first.exists());
        assert_eq!(image::image_dimensions(&second).unwrap(), (8, 4));
        // A JPEG turned by EXIF orientation is written upright.
        let o = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit/orient6.jpg");
        let turned = wallpaper_file(&o, &out).unwrap();
        let (w, h) = image::image_dimensions(&o).unwrap();
        assert_eq!(image::image_dimensions(&turned).unwrap(), (h, w));
        // A PNG called .jpg is converted (Windows goes by the name).
        let named = dir.path().join("c.jpg");
        std::fs::copy(&png, &named).unwrap();
        assert_ne!(wallpaper_file(&named, &out).unwrap(), named);
        assert!(matches!(wallpaper_file(&dir.path().join("gone.png"), &out), Err(MediaError::NotFound(_))));
    }
}
