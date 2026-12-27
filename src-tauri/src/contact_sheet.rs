//! A contact sheet: one picture with 16 frames of a video, their times, and what the video is.
//! The frames are the hover strip's (hover_strip.rs); it is saved in the Screenshots folder.

use std::path::Path;

use image::{Rgba, RgbaImage};
use tauri::AppHandle;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, GdiFlush, GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, TextOutW,
    ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, FW_NORMAL, OUT_DEFAULT_PRECIS, TRANSPARENT,
};

use crate::commands::blocking;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::decode::encode_jpeg;
use crate::hover_strip::{cell_origin, frame_times, rows, sheet, NoStrip, COLUMNS, FRAMES};

const GAP: u32 = 8;
const HEADER: u32 = 68;
const BG: Rgba<u8> = Rgba([0x0e, 0x0e, 0x0f, 255]);

/// `s` in Segoe UI, `height` pixels, as coverage per pixel (row by row), with its width and height.
fn text(s: &str, height: i32) -> Result<(Vec<u8>, u32, u32), MediaError> {
    let failed = || MediaError::Io(format!("text could not be drawn: {}", windows::core::Error::from_thread()));
    let units: Vec<u16> = s.encode_utf16().collect();
    // SAFETY: every object made here is let go of below; `bits` is read while the bitmap lives.
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(-height, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
        let old_font = SelectObject(dc, font.into());
        let drawn = (|| {
            let mut size = SIZE::default();
            if !GetTextExtentPoint32W(dc, &units, &mut size).as_bool() {
                return Err(failed());
            }
            let (w, h) = (size.cx.max(1), size.cy.max(1));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).map_err(|_| failed())?;
            let old = SelectObject(dc, bmp.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            let ok = TextOutW(dc, 0, 0, &units).as_bool() && GdiFlush().as_bool();
            let mask = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).chunks_exact(4).map(|p| p[1]).collect();
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            if ok { Ok((mask, w as u32, h as u32)) } else { Err(failed()) }
        })();
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        drawn
    }
}

fn blend(px: &mut Rgba<u8>, color: [u8; 3], a: u32) {
    for (c, to) in px.0.iter_mut().zip(color) {
        *c = ((*c as u32 * (255 - a) + to as u32 * a + 127) / 255) as u8;
    }
}

/// Draws `mask` with its top left corner at (x, y); what does not fit is left out.
fn draw(img: &mut RgbaImage, (mask, w, h): &(Vec<u8>, u32, u32), x: u32, y: u32, color: [u8; 3]) {
    for (i, a) in mask.iter().enumerate().filter(|(_, a)| **a > 0) {
        let (px, py) = (x + i as u32 % w, y + i as u32 / w);
        if px + GAP < img.width() && py < (y + h).min(img.height()) {
            blend(img.get_pixel_mut(px, py), color, *a as u32);
        }
    }
}

fn clock(t: f64) -> String {
    let s = t as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// `frames`: the sheet without gaps, as hover_strip packs it.
fn lay_out(frames: &RgbaImage, name: &str, facts: &str, times: &[f64]) -> Result<RgbaImage, MediaError> {
    let (fw, fh) = (frames.width() / COLUMNS, frames.height() / rows());
    let mut out = RgbaImage::from_pixel(COLUMNS * (fw + GAP) + GAP, HEADER + rows() * (fh + GAP), BG);
    draw(&mut out, &text(name, 22)?, GAP + 2, 6, [0xf2, 0xf2, 0xf3]);
    draw(&mut out, &text(facts, 15)?, GAP + 2, 38, [0xa8, 0xa8, 0xad]);
    for (i, t) in times.iter().enumerate() {
        let (sx, sy) = cell_origin(i as u32, fw, fh);
        let cell = image::imageops::crop_imm(frames, sx, sy, fw, fh).to_image();
        let (x, y) = (GAP + sx / fw * (fw + GAP), HEADER + sy / fh * (fh + GAP));
        image::imageops::replace(&mut out, &cell, x as i64, y as i64);
        let label = text(&clock(*t), 14)?;
        let (bw, bh) = (label.1 + 10, label.2 + 4);
        if bw < fw && bh < fh {
            for (px, py) in (0..bw).flat_map(|a| (0..bh).map(move |b| (a, b))) {
                blend(out.get_pixel_mut(x + fw - bw + px, y + fh - bh + py), [0, 0, 0], 170);
            }
            draw(&mut out, &label, x + fw - bw + 5, y + fh - bh + 2, [255, 255, 255]);
        }
    }
    Ok(out)
}

fn save(path: &Path) -> Result<String, MediaError> {
    let (frames, duration) = sheet(path, &|| false).map_err(|e| match e {
        NoStrip::TooShort => MediaError::Unsupported("the video is too short".into()),
        NoStrip::Failed(e) => MediaError::Decode(e),
        NoStrip::Cancelled => MediaError::Io("stopped".into()),
    })?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let picture = match crate::ffmpeg::probe(path).ok().and_then(|p| p.video) {
        Some(v) => Some((v.width, v.height)),
        None => crate::video_info::video_info(path).ok().and_then(|i| Some((i.width?, i.height?))),
    };
    let mb = std::fs::metadata(path)?.len() as f64 / 1e6;
    let mut facts = vec![clock(duration)];
    facts.extend(picture.map(|(w, h)| format!("{w} × {h}")));
    facts.push(if mb >= 1000.0 { format!("{:.2} GB", mb / 1000.0) } else { format!("{mb:.1} MB") });
    let sheet = lay_out(&frames, &name, &facts.join("  ·  "), &frame_times(duration))?;
    let dir = path.parent().ok_or_else(|| MediaError::NotFound(format!("{} has no folder", path.display())))?.join(crate::file_commands::SCREENSHOT_SUBFOLDER);
    let file = dir.join(format!("{} contact sheet.jpg", path.file_stem().unwrap_or_default().to_string_lossy()));
    let jpeg = encode_jpeg(&sheet, 90, [BG.0[0], BG.0[1], BG.0[2]]);
    Ok(crate::edit::output::write_atomic(&dir, &file, &jpeg)?.to_string_lossy().into_owned())
}

/// Saves the contact sheet of a video; answers with the new file's path.
#[tauri::command]
pub async fn save_contact_sheet(app: AppHandle, path: String) -> Result<String, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        debug_assert_eq!(FRAMES % COLUMNS, 0);
        save(Path::new(&path))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_keep_their_order_and_get_a_time_and_a_header() {
        let mut frames = RgbaImage::new(COLUMNS * 160, rows() * 90);
        for (x, y, p) in frames.enumerate_pixels_mut() {
            *p = Rgba([(x / 160 * 60) as u8, (y / 90 * 60) as u8, 200, 255]);
        }
        let out = lay_out(&frames, "Æble på træ.mkv", "1:00", &frame_times(64.0)).unwrap();
        assert_eq!(out.dimensions(), (4 * 168 + 8, HEADER + 4 * 98));
        for i in 0..FRAMES {
            let (c, r) = (i % COLUMNS, i / COLUMNS);
            let p = out.get_pixel(GAP + c * 168 + 5, HEADER + r * 98 + 5);
            assert_eq!(p.0, [(c * 60) as u8, (r * 60) as u8, 200, 255]);
            // The time in the corner: white letters on a darkened box.
            let corner = image::imageops::crop_imm(&out, GAP + c * 168 + 110, HEADER + r * 98 + 68, 50, 22).to_image();
            assert!(corner.pixels().any(|p| p.0[0] > 240), "cell {i}");
        }
        let header = image::imageops::crop_imm(&out, 0, 0, 300, 34).to_image();
        assert!(header.pixels().filter(|p| p.0[0] > 200).count() > 100);
    }

    #[test]
    fn times_read_as_the_player_shows_them() {
        assert_eq!([clock(5.9), clock(65.0), clock(3723.0)], ["0:05", "1:05", "1:02:03"]);
    }
}
