//! Tauri commands of the image viewer: the header facts the viewer sizes a photo by, and
//! screenshots of the visible part made from the original in Rust. The logic lives in plain
//! `*_impl` functions so it is tested without Tauri.

use std::path::Path;

use image::{imageops, RgbaImage};
use serde::Deserialize;
use tauri::AppHandle;

use crate::commands::blocking;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::image_header::ImageHeader;
use crate::protocol::AllowList;

/// A part of the picture as shown (orientation and view rotation applied), in image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

pub(crate) fn image_header_impl(allow: &AllowList, path: &str, page: u32) -> Result<ImageHeader, MediaError> {
    check_allowed(allow, path)?;
    crate::image_header::image_header(Path::new(path), page)
}

/// Size, content format, transparency, animation and pages of an image, from its header.
#[tauri::command]
pub async fn image_header(app: AppHandle, path: String, page: Option<u32>) -> Result<ImageHeader, MediaError> {
    blocking(&app, move |_, st| image_header_impl(&st.allow, &path, page.unwrap_or(0))).await
}

pub(crate) fn animation_info_impl(allow: &AllowList, path: &str) -> Result<crate::animation::AnimationInfo, MediaError> {
    check_allowed(allow, path)?;
    crate::animation::animation_info(Path::new(path))
}

/// Frame count and delays of an animated GIF, WebP or APNG (the viewer pauses and steps it).
#[tauri::command]
pub async fn animation_info(app: AppHandle, path: String) -> Result<crate::animation::AnimationInfo, MediaError> {
    blocking(&app, move |_, st| animation_info_impl(&st.allow, &path)).await
}

pub(crate) fn image_histogram_impl(allow: &AllowList, path: &str) -> Result<crate::histogram::Histogram, MediaError> {
    check_allowed(allow, path)?;
    crate::histogram::histogram(Path::new(path))
}

/// The info panel's histogram (red, green, blue, brightness) as ready SVG paths.
#[tauri::command]
pub async fn image_histogram(app: AppHandle, path: String) -> Result<crate::histogram::Histogram, MediaError> {
    blocking(&app, move |_, st| image_histogram_impl(&st.allow, &path)).await
}

/// Sets the image as the desktop background (converted upright into `dir` when Windows cannot
/// show the file as it is).
pub(crate) fn set_wallpaper_impl(allow: &AllowList, path: &str, dir: &Path) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    let file = crate::wallpaper::wallpaper_file(Path::new(path), dir)?;
    crate::wallpaper::set_desktop_wallpaper(&file)
}

/// "Set as desktop background" (context menu, images only).
#[tauri::command]
pub async fn set_wallpaper(app: AppHandle, path: String) -> Result<(), MediaError> {
    use tauri::Manager;
    let dir = app.path().local_data_dir().map_err(|e| MediaError::Io(format!("local data folder: {e}")))?.join("Lumen").join("wallpaper");
    blocking(&app, move |_, st| set_wallpaper_impl(&st.allow, &path, &dir)).await
}

/// Turns the upright image a quarter turn clockwise `quarter` times (the viewer's R key).
pub(crate) fn rotate_quarters(img: RgbaImage, quarter: u8) -> RgbaImage {
    match quarter % 4 {
        1 => imageops::rotate90(&img),
        2 => imageops::rotate180(&img),
        3 => imageops::rotate270(&img),
        _ => img,
    }
}

/// `region` clamped to a `w` x `h` image; `None` when nothing of it is inside.
pub(crate) fn clamp_region(r: Region, w: u32, h: u32) -> Option<Region> {
    let x = r.x.min(w);
    let y = r.y.min(h);
    let rw = r.w.min(w - x);
    let rh = r.h.min(h - y);
    (rw > 0 && rh > 0).then_some(Region { x, y, w: rw, h: rh })
}

/// Frame `index` of an animated GIF, WebP or APNG, composited as it is shown while playing.
fn animation_frame(path: &Path, index: u32) -> Result<RgbaImage, MediaError> {
    let mut frame = None;
    crate::animation::decode_frames(path, index..=index, |_, img| frame = Some(img))?;
    frame.ok_or_else(|| MediaError::NotFound(format!("frame {} of {}", index + 1, path.display())))
}

/// The image as shown (view rotation applied), cropped to `region` when given. `frame`: the
/// animation frame on screen (an animation's still decode is its first frame).
fn visible_part(path: &str, page: u32, frame: Option<u32>, region: Option<Region>, quarter: u8) -> Result<RgbaImage, MediaError> {
    // An SVG's region is in the pixels of its own size (the header's), which can be larger than a
    // whole rendering goes: only that part is drawn, at that size.
    if let (Some(region), None) = (region, frame) {
        if crate::image_header::format_of(Path::new(path))? == "svg" {
            return visible_vector(Path::new(path), region, quarter);
        }
    }
    let img = match frame {
        Some(i) => animation_frame(Path::new(path), i)?,
        None => crate::decode::decode_page_full(Path::new(path), page)?.0,
    };
    let img = rotate_quarters(img, quarter);
    let Some(region) = region else { return Ok(img) };
    let r = clamp_region(region, img.width(), img.height())
        .ok_or_else(|| MediaError::Unsupported("the visible part is outside the image".into()))?;
    if (r.x, r.y, r.w, r.h) == (0, 0, img.width(), img.height()) {
        return Ok(img);
    }
    Ok(imageops::crop_imm(&img, r.x, r.y, r.w, r.h).to_image())
}

/// `region` of a view turned `quarter` times, as a region of the unturned `w` x `h` image.
pub(crate) fn unturned_region(r: Region, w: u32, h: u32, quarter: u8) -> Region {
    match quarter % 4 {
        1 => Region { x: r.y, y: h - r.x - r.w, w: r.h, h: r.w },
        2 => Region { x: w - r.x - r.w, y: h - r.y - r.h, w: r.w, h: r.h },
        3 => Region { x: w - r.y - r.h, y: r.x, w: r.h, h: r.w },
        _ => r,
    }
}

fn visible_vector(path: &Path, region: Region, quarter: u8) -> Result<RgbaImage, MediaError> {
    let (w, h) = crate::vector::size(path)?;
    let (tw, th) = if quarter % 2 == 1 { (h, w) } else { (w, h) };
    let r = clamp_region(region, tw, th).ok_or_else(|| MediaError::Unsupported("the visible part is outside the image".into()))?;
    let o = unturned_region(r, w, h, quarter);
    Ok(rotate_quarters(crate::vector::render_part(path, o.x, o.y, o.w, o.h)?, quarter))
}

/// The visible part of the image (after the view's rotation) as a PNG, saved like a screenshot
/// (`Screenshots` subfolder, never overwriting). Returns the path written.
pub(crate) fn save_image_region_impl(allow: &AllowList, path: &str, page: u32, frame: Option<u32>, region: Region, quarter: u8) -> Result<String, MediaError> {
    check_allowed(allow, path)?;
    let part = visible_part(path, page, frame, Some(region), quarter)?;
    // The screenshot keeps the photo's colour profile (a P3 photo stays P3).
    let icc = crate::icc::display_profile(Path::new(path), page);
    let png = crate::image_view::encode_png_fast_icc(&part, icc.as_deref())?;
    crate::file_commands::save_screenshot_impl(allow, path, "", &png)
}

/// Ctrl+E on a photo: the visible part, from the original pixels (of `frame` for an animation).
#[tauri::command]
pub async fn save_image_region(app: AppHandle, path: String, page: Option<u32>, frame: Option<u32>, region: Region, quarter: u8) -> Result<String, MediaError> {
    blocking(&app, move |_, st| save_image_region_impl(&st.allow, &path, page.unwrap_or(0), frame, region, quarter)).await
}

pub(crate) fn copy_image_impl(allow: &AllowList, path: &str, page: u32, frame: Option<u32>, region: Option<Region>, quarter: u8) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    let part = visible_part(path, page, frame, region, quarter)?;
    crate::image_clipboard::set_image(&part)
}

/// Ctrl+Shift+E on a photo: the visible part (or with no region the whole image) as a picture on
/// the clipboard, for pasting into chat, mail or documents.
#[tauri::command]
pub async fn copy_image(app: AppHandle, path: String, page: Option<u32>, frame: Option<u32>, region: Option<Region>, quarter: u8) -> Result<(), MediaError> {
    blocking(&app, move |_, st| copy_image_impl(&st.allow, &path, page.unwrap_or(0), frame, region, quarter)).await
}

pub(crate) fn image_text_impl(allow: &AllowList, path: &str, page: u32, frame: Option<u32>, quarter: u8) -> Result<crate::ocr::PictureText, MediaError> {
    check_allowed(allow, path)?;
    crate::ocr::read_text(&visible_part(path, page, frame, None, quarter)?)
}

/// W on a photo: the words in the picture as shown and where they are, read by Windows on this
/// computer. Nothing is stored.
#[tauri::command]
pub async fn image_text(app: AppHandle, path: String, page: Option<u32>, frame: Option<u32>, quarter: u8) -> Result<crate::ocr::PictureText, MediaError> {
    blocking(&app, move |_, st| image_text_impl(&st.allow, &path, page.unwrap_or(0), frame, quarter)).await
}

/// Keeps the display on while a slideshow runs (`on`), or lets it sleep again. The request
/// belongs to the thread that makes it, so one long-lived thread holds it.
#[tauri::command]
pub fn keep_display_awake(on: bool) -> Result<(), MediaError> {
    display_awake(on)
}

pub(crate) fn display_awake(on: bool) -> Result<(), MediaError> {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};
    static HOLDER: OnceLock<Mutex<Sender<bool>>> = OnceLock::new();
    let holder = HOLDER.get_or_init(|| {
        let (tx, rx) = channel::<bool>();
        let spawned = std::thread::Builder::new().name("display-awake".into()).spawn(move || {
            use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
            for on in rx {
                let flags = if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
                // SAFETY: plain Win32 call on this thread; 0 means it failed.
                if unsafe { SetThreadExecutionState(flags) }.0 == 0 {
                    eprintln!("lumen: could not {} the display awake", if on { "keep" } else { "stop keeping" });
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("lumen: could not start the display-awake thread: {e}");
        }
        Mutex::new(tx)
    });
    holder
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(on)
        .map_err(|_| MediaError::Io("the display-awake thread is not running".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn allow(dir: &Path) -> AllowList {
        let a = AllowList::new();
        a.set_folder(dir.to_path_buf());
        a
    }

    #[test]
    fn animation_info_checks_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let a = allow(dir.path());
        let p = dir.path().join("a.gif");
        crate::animation::tests::gif(&p, 3);
        assert_eq!(animation_info_impl(&a, &p.to_string_lossy()).unwrap().frames, 3);
        let q = other.path().join("b.gif");
        crate::animation::tests::gif(&q, 3);
        assert!(matches!(animation_info_impl(&a, &q.to_string_lossy()), Err(MediaError::AccessDenied(_))));
        assert!(image_histogram_impl(&a, &p.to_string_lossy()).is_ok());
        // Refused before anything is converted or set (no test ever sets the real background).
        assert!(matches!(set_wallpaper_impl(&a, &q.to_string_lossy(), dir.path()), Err(MediaError::AccessDenied(_))));
        assert!(matches!(image_histogram_impl(&a, &q.to_string_lossy()), Err(MediaError::AccessDenied(_))));
    }

    #[test]
    fn regions_are_clamped() {
        let r = |x, y, w, h| Region { x, y, w, h };
        assert_eq!(clamp_region(r(0, 0, 10, 10), 100, 50), Some(r(0, 0, 10, 10)));
        assert_eq!(clamp_region(r(90, 40, 30, 30), 100, 50), Some(r(90, 40, 10, 10)));
        assert_eq!(clamp_region(r(100, 0, 5, 5), 100, 50), None);
        assert_eq!(clamp_region(r(0, 0, 0, 5), 100, 50), None);
    }

    #[test]
    fn rotation_turns_clockwise() {
        let mut img = RgbaImage::from_pixel(4, 2, Rgba([0, 0, 0, 255]));
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        let once = rotate_quarters(img.clone(), 1);
        assert_eq!(once.dimensions(), (2, 4));
        assert_eq!(once.get_pixel(1, 0)[0], 255, "top-left moves to top-right");
        assert_eq!(rotate_quarters(img.clone(), 4).dimensions(), (4, 2));
        assert_eq!(rotate_quarters(img, 3).get_pixel(0, 3)[0], 255);
    }

    #[test]
    fn saves_the_visible_part_from_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let a = allow(dir.path());
        let src = dir.path().join("Foto.png");
        let mut img = RgbaImage::from_pixel(60, 40, Rgba([10, 20, 30, 255]));
        img.put_pixel(50, 30, Rgba([200, 100, 0, 255]));
        img.save(&src).unwrap();
        let s = src.to_string_lossy().into_owned();
        let out = save_image_region_impl(&a, &s, 0, None, Region { x: 40, y: 20, w: 20, h: 20 }, 0).unwrap();
        assert_eq!(Path::new(&out), dir.path().join("Screenshots").join("Foto.png"));
        let shot = image::open(&out).unwrap().to_rgba8();
        assert_eq!(shot.dimensions(), (20, 20));
        assert_eq!(shot.get_pixel(10, 10)[0], 200);
        // A second one never overwrites; a rotated view crops the rotated picture.
        let out2 = save_image_region_impl(&a, &s, 0, None, Region { x: 0, y: 0, w: 999, h: 999 }, 1).unwrap();
        assert_eq!(visible_part(&s, 0, None, None, 2).unwrap().dimensions(), (60, 40));
        assert!(out2.ends_with("Foto (2).png"), "{out2}");
        assert_eq!(image::open(&out2).unwrap().to_rgba8().dimensions(), (40, 60));
        assert!(save_image_region_impl(&a, &s, 0, None, Region { x: 500, y: 0, w: 5, h: 5 }, 0).is_err());
        let outside = tempfile::tempdir().unwrap();
        let o = outside.path().join("x.png").to_string_lossy().into_owned();
        assert!(matches!(save_image_region_impl(&a, &o, 0, None, Region { x: 0, y: 0, w: 1, h: 1 }, 0), Err(MediaError::AccessDenied(_))));
    }

    #[test]
    fn unturned_regions_match_cropping_the_turned_image() {
        let img = RgbaImage::from_fn(7, 5, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        let r = Region { x: 1, y: 2, w: 3, h: 2 };
        for q in 0..4u8 {
            let turned = rotate_quarters(img.clone(), q);
            let want = imageops::crop_imm(&turned, r.x, r.y, r.w, r.h).to_image();
            let o = unturned_region(r, 7, 5, q);
            let got = rotate_quarters(imageops::crop_imm(&img, o.x, o.y, o.w, o.h).to_image(), q);
            assert_eq!(got, want, "quarter {q}");
        }
    }

    #[test]
    fn a_large_svg_saves_the_part_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let a = allow(dir.path());
        let p = dir.path().join("map.svg");
        std::fs::write(
            &p,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="20000" height="100">
            <rect width="10000" height="100" fill="#0000ff"/><rect x="10000" width="10000" height="100" fill="#ff0000"/></svg>"##,
        )
        .unwrap();
        let s = p.to_string_lossy().into_owned();
        // The header's pixels, far past the 8192 px a whole rendering is limited to.
        let out = save_image_region_impl(&a, &s, 0, None, Region { x: 15000, y: 0, w: 50, h: 50 }, 0).unwrap();
        let shot = image::open(&out).unwrap().to_rgba8();
        assert_eq!(shot.dimensions(), (50, 50));
        assert_eq!(shot.get_pixel(10, 10).0, [255, 0, 0, 255]);
        // Turned a quarter: 100 x 20000 on screen; its bottom shows the right (red) end.
        let turned = visible_part(&s, 0, None, Some(Region { x: 0, y: 19000, w: 100, h: 50 }), 1).unwrap();
        assert_eq!(turned.dimensions(), (100, 50));
        assert_eq!(turned.get_pixel(50, 25).0, [255, 0, 0, 255]);
        let top = visible_part(&s, 0, None, Some(Region { x: 0, y: 0, w: 100, h: 50 }), 1).unwrap();
        assert_eq!(top.get_pixel(50, 25).0, [0, 0, 255, 255]);
        assert!(visible_part(&s, 0, None, Some(Region { x: 20000, y: 0, w: 5, h: 5 }), 0).is_err());
    }

    #[test]
    fn an_animation_saves_the_frame_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let a = allow(dir.path());
        let p = dir.path().join("Loop.gif");
        crate::animation::tests::gif(&p, 5);
        let s = p.to_string_lossy().into_owned();
        let all = Region { x: 0, y: 0, w: 8, h: 4 };
        let out = save_image_region_impl(&a, &s, 0, Some(3), all, 0).unwrap();
        let shot = image::open(&out).unwrap().to_rgba8();
        assert_eq!(shot.dimensions(), (8, 4));
        assert_eq!(shot.get_pixel(0, 0)[0], 30, "frame 4, not the first");
        assert_eq!(visible_part(&s, 0, None, None, 0).unwrap().get_pixel(0, 0)[0], 0);
        assert!(matches!(visible_part(&s, 0, Some(9), None, 0), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn display_awake_toggles() {
        display_awake(true).unwrap();
        display_awake(false).unwrap();
    }

    #[test]
    fn header_checks_the_allow_list() {
        let dir = tempfile::tempdir().unwrap();
        let a = allow(dir.path());
        let p = dir.path().join("a.png");
        RgbaImage::new(3, 2).save(&p).unwrap();
        let h = image_header_impl(&a, &p.to_string_lossy(), 0).unwrap();
        assert_eq!((h.width, h.height), (3, 2));
        let other = tempfile::tempdir().unwrap();
        let q = other.path().join("a.png");
        assert!(matches!(image_header_impl(&a, &q.to_string_lossy(), 0), Err(MediaError::AccessDenied(_))));
    }
}
