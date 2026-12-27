//! The text in a picture, read by the text recognition built into Windows (`Windows.Media.Ocr`):
//! it runs on this computer, needs no download and stores nothing. The viewer lays the words over
//! the picture so they can be selected and copied.

use image::{imageops, GrayImage, RgbaImage};
use serde::Serialize;
use windows::core::{Interface, HRESULT};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::Buffer;
use windows::Win32::System::WinRT::IBufferByteAccess;

use crate::error::MediaError;

/// Pictures with a longer side below this are doubled first: small print in a screenshot is a few
/// pixels high, and the recognizer misses or misreads it at that size.
const ENLARGE_BELOW: u32 = 2600;
/// With this many letters in real words a picture is the right way up.
const ENOUGH_LETTERS: usize = 12;

/// One word; the box is in shares (0 to 1) of the picture's width and height.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextWord {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PictureText {
    /// Degrees clockwise the text leans: the boxes are upright, and fit the picture once turned
    /// this much about its centre.
    pub angle: f32,
    /// The words were found with the picture turned this many quarter turns clockwise (0 to 3);
    /// their boxes are in shares of that turned picture.
    pub turned: u8,
    /// Words by line, in reading order.
    pub lines: Vec<Vec<TextWord>>,
}

fn win(what: &str) -> impl Fn(windows::core::Error) -> MediaError + '_ {
    move |e| MediaError::Io(format!("text recognition, {what}: {e}"))
}

/// The recognizer for the first of the user's Windows languages that has one.
fn engine() -> Result<OcrEngine, MediaError> {
    OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| {
        // A null result (S_OK as the "error") means no language has a recognizer installed.
        if e.code() == HRESULT(0) {
            MediaError::Unsupported("Windows has no text recognition for your languages. Add it under Settings, Time & language, Language".into())
        } else {
            win("start")(e)
        }
    })
}

/// Grey levels of the picture; see-through parts get the ground its text stands out from.
fn flatten(img: &RgbaImage) -> GrayImage {
    let luma = |p: &[u8; 4]| (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000;
    let (mut sum, mut weight) = (0u64, 0u64);
    let mut clear = false;
    for p in img.pixels() {
        clear |= p[3] < 255;
        sum += luma(&p.0) as u64 * p[3] as u64;
        weight += p[3] as u64;
    }
    // Light artwork on nothing (a white logo) is read on black, all else on white.
    let ground: u32 = if clear && weight > 0 && sum / weight > 127 { 0 } else { 255 };
    let grey = img.pixels().map(|p| ((luma(&p.0) * p[3] as u32 + ground * (255 - p[3] as u32)) / 255) as u8).collect();
    GrayImage::from_raw(img.width(), img.height(), grey).expect("one byte per pixel")
}

/// The size the picture is read at: small ones doubled, none past what Windows takes.
fn read_size(w: u32, h: u32, max: u32) -> (u32, u32) {
    let long = w.max(h).max(1);
    let scale = if long < ENLARGE_BELOW { 2.0 } else { 1.0f64 }.min(max as f64 / long as f64);
    let side = |v: u32| ((v as f64 * scale).round() as u32).clamp(1, max);
    (side(w), side(h))
}

fn bitmap(grey: &GrayImage) -> windows::core::Result<SoftwareBitmap> {
    let bytes = grey.as_raw();
    let buffer = Buffer::Create(bytes.len() as u32)?;
    buffer.SetLength(bytes.len() as u32)?;
    // SAFETY: the buffer was made with room for all of `bytes`, and nothing else holds it.
    unsafe {
        let to = buffer.cast::<IBufferByteAccess>()?.Buffer()?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
    }
    SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Gray8, grey.width() as i32, grey.height() as i32)
}

/// The words in `img`; no lines when there is no text. Windows finds nothing, or a few stray
/// letters, in a picture lying on its side: one without real words is tried the other ways up too.
pub fn read_text(img: &RgbaImage) -> Result<PictureText, MediaError> {
    let engine = engine()?;
    let max = OcrEngine::MaxImageDimension().map_err(win("limits"))?;
    let mut grey = flatten(img);
    let (w, h) = read_size(grey.width(), grey.height(), max);
    if (w, h) != grey.dimensions() {
        grey = imageops::resize(&grey, w, h, imageops::FilterType::CatmullRom);
    }
    let upright = read_grey(&engine, &grey)?;
    let found = word_letters(&upright);
    if found >= ENOUGH_LETTERS {
        return Ok(upright);
    }
    let (mut best, mut most) = (upright, found * 2);
    for (turned, grey) in [(1, imageops::rotate90(&grey)), (3, imageops::rotate270(&grey)), (2, imageops::rotate180(&grey))] {
        let text = read_grey(&engine, &grey)?;
        let letters = word_letters(&text);
        if letters > most {
            most = letters;
            best = PictureText { turned, ..text };
        }
    }
    Ok(best)
}

/// Letters and digits in words of three or more: text on its side reads as single ones ("o", "00").
fn word_letters(text: &PictureText) -> usize {
    text.lines.iter().flatten().map(|w| w.text.chars().filter(|c| c.is_alphanumeric()).count()).filter(|&n| n >= 3).sum()
}

fn read_grey(engine: &OcrEngine, grey: &GrayImage) -> Result<PictureText, MediaError> {
    let (w, h) = grey.dimensions();
    let bitmap = bitmap(grey).map_err(win("picture"))?;
    let found = engine.RecognizeAsync(&bitmap).and_then(|r| r.join()).map_err(win("read"))?;
    // No value when no text was found or it stands straight.
    let angle = found.TextAngle().and_then(|a| a.Value()).unwrap_or(0.0) as f32;
    let lines = lines_of(&found, w as f32, h as f32).map_err(win("result"))?;
    Ok(straighten(PictureText { angle, turned: 0, lines }, w as f32, h as f32))
}

/// Windows guesses a lean of a few degrees for a few short words that stand straight. The words
/// are put back where they are in the picture, and stay there when their lines are no taller so
/// than leaning (really leaning lines are).
fn straighten(text: PictureText, w: f32, h: f32) -> PictureText {
    if text.angle == 0.0 {
        return text;
    }
    let (sin, cos) = text.angle.to_radians().sin_cos();
    let turned = |word: &TextWord| {
        let (dx, dy) = ((word.x + word.w / 2.0 - 0.5) * w, (word.y + word.h / 2.0 - 0.5) * h);
        let (cx, cy) = ((dx * cos - dy * sin) / w + 0.5, (dx * sin + dy * cos) / h + 0.5);
        TextWord { x: cx - word.w / 2.0, y: cy - word.h / 2.0, ..word.clone() }
    };
    let lines: Vec<Vec<TextWord>> = text.lines.iter().map(|l| l.iter().map(turned).collect()).collect();
    if heights(&lines) <= heights(&text.lines) {
        PictureText { angle: 0.0, lines, ..text }
    } else {
        text
    }
}

/// The heights of all lines together.
fn heights(lines: &[Vec<TextWord>]) -> f32 {
    lines
        .iter()
        .map(|l| l.iter().map(|w| w.y + w.h).fold(f32::MIN, f32::max) - l.iter().map(|w| w.y).fold(f32::MAX, f32::min))
        .sum()
}

fn lines_of(found: &windows::Media::Ocr::OcrResult, w: f32, h: f32) -> windows::core::Result<Vec<Vec<TextWord>>> {
    let mut lines = Vec::new();
    for line in found.Lines()? {
        let mut words = Vec::new();
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            words.push(TextWord { text: word.Text()?.to_string(), x: r.X / w, y: r.Y / h, w: r.Width / w, h: r.Height / h });
        }
        if !words.is_empty() {
            lines.push(words);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// "Lumen 2026" and "Second line" drawn with a system font, `size` px high.
    fn sample(size: u32, ink: &str, ground: Option<&str>) -> RgbaImage {
        drawn(size, 14, ink, ground, ["Lumen 2026", "Second line"])
    }

    fn drawn(size: u32, ems: u32, ink: &str, ground: Option<&str>, [one, two]: [&str; 2]) -> RgbaImage {
        let (w, h) = (size * ems, size * 5);
        let back = ground.map(|g| format!(r#"<rect width="{w}" height="{h}" fill="{g}"/>"#)).unwrap_or_default();
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">{back}<g font-family="Segoe UI" font-size="{size}" fill="{ink}"><text x="{size}" y="{}">{one}</text><text x="{size}" y="{}">{two}</text></g></svg>"#,
            size * 2,
            size * 4
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.svg");
        std::fs::write(&p, svg).unwrap();
        crate::decode::decode_page_full(&p, 0).unwrap().0
    }

    fn text(t: &PictureText) -> Vec<String> {
        t.lines.iter().map(|l| l.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")).collect()
    }

    #[test]
    fn reads_words_line_by_line_with_their_places() {
        let t = read_text(&sample(40, "#000", Some("#fff"))).unwrap();
        assert_eq!(text(&t), ["Lumen 2026", "Second line"]);
        let (first, second) = (&t.lines[0][0], &t.lines[0][1]);
        assert!((first.x - 1.0 / 14.0).abs() < 0.02, "{first:?}");
        assert!(first.y > 0.1 && first.y + first.h < 0.5, "{first:?}");
        assert!(second.x > first.x + first.w);
        assert!(t.lines[1][0].y > 0.5);
        assert_eq!(t.angle, 0.0, "straight text is not turned");
    }

    #[test]
    fn reads_small_print_light_on_dark_and_transparent_pictures() {
        assert_eq!(text(&read_text(&sample(13, "#000", Some("#fff"))).unwrap()), ["Lumen 2026", "Second line"]);
        assert_eq!(text(&read_text(&sample(30, "#eee", Some("#111"))).unwrap()), ["Lumen 2026", "Second line"]);
        assert_eq!(text(&read_text(&sample(30, "#000", None)).unwrap()), ["Lumen 2026", "Second line"]);
        assert_eq!(text(&read_text(&sample(30, "#fff", None)).unwrap()), ["Lumen 2026", "Second line"]);
    }

    #[test]
    fn leaning_text_keeps_its_angle() {
        // Two words 1000 px apart on a line leaning 5 degrees, in Windows' upright boxes.
        let word = |x: f32| TextWord { text: "ord".into(), x, y: 0.5, w: 0.05, h: 0.03 };
        let t = straighten(PictureText { angle: 5.0, turned: 0, lines: vec![vec![word(0.0), word(0.9)]] }, 1000.0, 1000.0);
        assert_eq!((t.angle, t.lines[0][0].y), (5.0, 0.5));
    }

    #[test]
    fn reads_a_picture_lying_on_its_side_or_upside_down() {
        let up = sample(30, "#000", Some("#fff"));
        // Turned clockwise once, it takes three more turns to stand upright.
        for (img, turned) in [(imageops::rotate90(&up), 3), (imageops::rotate270(&up), 1)] {
            let t = read_text(&img).unwrap();
            assert_eq!((text(&t), t.turned), (vec!["Lumen 2026".to_string(), "Second line".to_string()], turned));
            assert!((t.lines[0][0].x - 1.0 / 14.0).abs() < 0.02, "shares of the upright picture");
        }
        // On its side this one gives stray letters rather than nothing.
        let lines = ["Vi ses på Østerbrogade 12, 2100 København Ø.", "Reference: LMN-48213-X"];
        let t = read_text(&imageops::rotate270(&drawn(28, 26, "#111", Some("#fff"), lines))).unwrap();
        assert_eq!((text(&t), t.turned), (lines.map(String::from).to_vec(), 1));
    }

    #[test]
    fn no_text_is_not_an_error() {
        assert!(read_text(&RgbaImage::from_pixel(300, 200, Rgba([90, 120, 60, 255]))).unwrap().lines.is_empty());
        assert!(read_text(&RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 0]))).unwrap().lines.is_empty());
    }

    #[test]
    fn sizes_stay_within_what_windows_takes() {
        assert_eq!(read_size(800, 600, 10_000), (1600, 1200));
        assert_eq!(read_size(6000, 4000, 10_000), (6000, 4000));
        assert_eq!(read_size(3000, 20_000, 10_000), (1500, 10_000));
        assert_eq!(read_size(1, 60_000, 10_000), (1, 10_000));
        assert_eq!(read_size(800, 600, 1000), (1000, 750));
    }
}
