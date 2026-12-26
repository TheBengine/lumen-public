//! Image decoding: thumbnails and display-size decoding. No Tauri dependency.

use crate::error::MediaError;
use crate::scan::classify;
use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{imageops, ImageFormat, RgbaImage};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

/// Largest image any decoder may allocate for, in pixels (about 1 GB as RGBA). Shared by the JPEG,
/// JXL and WIC paths: allocation failure aborts the process (it bypasses `catch_unwind`), so one
/// hostile file must be rejected from its header before any pixel buffer exists.
pub(crate) const MAX_PIXELS: u64 = 250_000_000;

/// Cap on jpeg-decoder's output buffer (4 bytes per pixel covers CMYK at the pixel cap).
const MAX_JPEG_BUFFER: usize = (MAX_PIXELS as usize) * 4;

/// Above this many pixels an image is decoded alone (see `decode_raw`).
const LARGE_PIXELS: u64 = 60_000_000;
static LARGE_DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Very large images (plots, scans, panoramas) need a gigabyte or more while they decode: every
/// decoder takes this guard once it knows how many pixels it will allocate, so only one of them
/// runs at a time and a folder of them cannot use up the memory. `None` for ordinary sizes.
pub(crate) fn large_decode_guard(w: u64, h: u64) -> Option<std::sync::MutexGuard<'static, ()>> {
    (w.saturating_mul(h) > LARGE_PIXELS).then(|| LARGE_DECODE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Rejects empty images and images above [`MAX_PIXELS`].
pub(crate) fn check_dimensions(w: u64, h: u64) -> Result<(), MediaError> {
    if w == 0 || h == 0 {
        return Err(MediaError::Decode(format!("image has no pixels ({w}x{h})")));
    }
    match w.checked_mul(h) {
        Some(n) if n <= MAX_PIXELS => Ok(()),
        _ => Err(MediaError::Decode(format!("image too large ({w}x{h})"))),
    }
}

/// Long edge of the result is at most `edge`; EXIF orientation applied.
pub fn decode_thumbnail(path: &Path, edge: u32) -> Result<RgbaImage, MediaError> {
    decode_fit(path, edge, FilterType::Bilinear, 0)
}

/// Like [`decode_thumbnail`] but with the higher-quality Lanczos3 filter.
pub fn decode_for_display(path: &Path, max_edge: u32) -> Result<RgbaImage, MediaError> {
    decode_fit(path, max_edge, FilterType::Lanczos3, 0)
}

/// [`decode_for_display`] of page `page` (TIFF; other formats have only page 0).
pub fn decode_page_for_display(path: &Path, max_edge: u32, page: u32) -> Result<RgbaImage, MediaError> {
    decode_fit(path, max_edge, FilterType::Lanczos3, page)
}

/// Page `page` for a quick look: the fast filter of the thumbnails, at a larger edge.
pub fn decode_page_quick(path: &Path, max_edge: u32, page: u32) -> Result<RgbaImage, MediaError> {
    decode_fit(path, max_edge, FilterType::Bilinear, page)
}

fn decode_fit(path: &Path, max_edge: u32, filter: FilterType, page: u32) -> Result<RgbaImage, MediaError> {
    let (img, orientation) = decode_guarded(path, max_edge, page)?;
    let img = shrink_to_fit(img, max_edge, filter)?;
    Ok(apply_orientation(img, orientation))
}

/// Full-resolution decode with EXIF orientation applied. Also returns the file's original
/// orientation value (1 when none, or when the codec already applied it).
pub fn decode_full(path: &Path) -> Result<(RgbaImage, u32), MediaError> {
    decode_page_full(path, 0)
}

/// [`decode_full`] of page `page`.
pub fn decode_page_full(path: &Path, page: u32) -> Result<(RgbaImage, u32), MediaError> {
    let (img, orientation) = decode_guarded(path, u32::MAX, page)?;
    Ok((apply_orientation(img, orientation), orientation))
}

/// Like [`decode_full`], but a JPEG may decode DCT-scaled to the smallest 1/8..1/1 scale whose
/// long edge is still >= `target` (other formats decode at full size).
pub fn decode_scaled(path: &Path, target: u32) -> Result<(RgbaImage, u32), MediaError> {
    let (img, orientation) = decode_guarded(path, target, 0)?;
    Ok((apply_orientation(img, orientation), orientation))
}

/// [`decode_raw`] behind `classify` and a panic guard. `target` is the JPEG DCT-downscale hint.
fn decode_guarded(path: &Path, target: u32, page: u32) -> Result<(RgbaImage, u32), MediaError> {
    let (_, ext) = classify(path).ok_or_else(|| {
        MediaError::Unsupported(
            path.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default(),
        )
    })?;
    // Decoders must never take the worker down on hostile input.
    catch_unwind(AssertUnwindSafe(|| decode_raw(path, &ext, target, page)))
        .unwrap_or_else(|_| Err(MediaError::Decode(format!("decoder panicked on {}", path.display()))))
}

/// Decodes at full size. Returns the image and its EXIF orientation (1 when none/not applicable).
fn decode_raw(path: &Path, ext: &str, target: u32, page: u32) -> Result<(RgbaImage, u32), MediaError> {
    // Camera RAW files look like TIFF (or ISO-BMFF) inside: their extension decides.
    if crate::raw_preview::is_raw(ext) {
        if page > 0 {
            return Err(MediaError::NotFound(format!("page {} of a single-page image", page + 1)));
        }
        return crate::raw_preview::decode(path, target);
    }
    // The content decides, not the name: images saved from the web often carry the wrong
    // extension (a WebP or AVIF called .png or .jpeg).
    let ext = sniffed_ext(path).unwrap_or(ext);
    use crate::wic::Pick;
    if page > 0 && !matches!(ext, "tif" | "tiff") {
        return Err(MediaError::NotFound(format!("page {} of a single-page image", page + 1)));
    }
    // The HEIF/AVIF codec applies irot/imir itself (see wic::decode), so report orientation 1.
    let format = match ext {
        "jpg" | "jpeg" | "jfif" | "jpe" => return decode_jpeg(&std::fs::read(path)?, target),
        // WIC reads TIFF pages as stored; the first page's orientation tag is applied here.
        "tif" | "tiff" => {
            let img = crate::wic::decode_pick(path, Pick::Index(page), target)?;
            return Ok((img, if page == 0 { file_orientation(path) } else { 1 }));
        }
        "ico" | "cur" => return crate::wic::decode_pick(path, Pick::Largest, target).map(|i| (i, 1)),
        "dds" => return crate::wic::decode_pick(path, Pick::Index(0), target).map(|i| (i, 1)),
        "jxl" => return decode_jxl(&std::fs::read(path)?).map(|i| (i, 1)),
        "heic" | "heif" | "avif" => return crate::wic::decode_scaled(path, target).map(|i| (i, 1)),
        // Drawn at the size asked for, so vectors stay sharp at any size.
        "svg" | "svgz" => return crate::vector::render(path, target).map(|i| (i, 1)),
        "psd" | "psb" => return crate::psd::decode(path).map(|i| (i, 1)),
        "png" => ImageFormat::Png,
        "webp" => ImageFormat::WebP,
        "gif" => ImageFormat::Gif,
        "bmp" => ImageFormat::Bmp,
        other => return Err(MediaError::Unsupported(other.to_string())),
    };
    let bytes = std::fs::read(path)?;
    let err = |e: image::ImageError| MediaError::Decode(e.to_string());
    let (w, h) = image::ImageReader::with_format(Cursor::new(&bytes), format).into_dimensions().map_err(err)?;
    check_dimensions(w as u64, h as u64)?;
    let _one_at_a_time = large_decode_guard(w as u64, h as u64);
    let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
    // The image crate's own cap (512 MB) refuses images our own limit ([`MAX_PIXELS`]) allows.
    reader.no_limits();
    let img = reader.decode().map_err(err)?;
    drop(bytes);
    Ok((img.into_rgba8(), 1))
}

/// The format the first bytes of the file say it is, as one of our extensions; `None` when they
/// are not recognised (the name's extension is used then) or the file cannot be read (the decode
/// reports that).
pub(crate) fn sniffed_ext(path: &Path) -> Option<&'static str> {
    use std::io::Read;
    let mut head = [0u8; 32];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    sniff(&head[..n])
}

pub(crate) fn sniff(head: &[u8]) -> Option<&'static str> {
    let brand = |b: &[u8]| head.len() >= 12 && &head[4..8] == b"ftyp" && head[8..12].eq_ignore_ascii_case(b);
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("gif")
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some("webp")
    } else if head.starts_with(&[0xFF, 0x0A]) || head.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") {
        Some("jxl")
    } else if brand(b"avif") || brand(b"avis") {
        Some("avif")
    } else if [&b"heic"[..], b"heix", b"hevc", b"mif1", b"msf1"].iter().any(|b| brand(b)) {
        Some("heic")
    } else if head.starts_with(b"BM") {
        Some("bmp")
    } else if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        Some("tif")
    } else if head.len() >= 6 && (head.starts_with(&[0, 0, 1, 0]) || head.starts_with(&[0, 0, 2, 0])) && head[4..6] != [0, 0] {
        Some("ico")
    } else if head.starts_with(b"DDS ") {
        Some("dds")
    } else if head.starts_with(b"8BPS") {
        Some("psd")
    } else {
        None
    }
}

/// [`decode_jpeg`] for JPEG bytes found elsewhere (a RAW file's embedded preview).
pub(crate) fn decode_jpeg_bytes(bytes: &[u8], target: u32) -> Result<(RgbaImage, u32), MediaError> {
    decode_jpeg(bytes, target)
}

/// DCT-scaled JPEG decode: the decoder picks the smallest 1/8..1/1 scale whose long edge is still
/// >= `target`, so huge photos are never decoded at full size.
fn decode_jpeg(bytes: &[u8], target: u32) -> Result<(RgbaImage, u32), MediaError> {
    // Truncated files (camera import still copying) must fail, never yield a half-grey image.
    if !has_eoi_after_scan_start(bytes) {
        return Err(MediaError::Decode("jpeg: truncated or empty file".into()));
    }
    let orientation = exif_orientation(bytes);
    // libjpeg-turbo is about three times faster; what it refuses (CMYK, odd files) takes the
    // pure-Rust decoder, which also reports the error if the file really is broken.
    match decode_jpeg_turbo(bytes, target) {
        Ok(Some(img)) => Ok((img, orientation)),
        Ok(None) => decode_jpeg_pure(bytes, target, orientation),
        Err(_) => decode_jpeg_pure(bytes, target, orientation),
    }
}

/// `None` for colour spaces libjpeg-turbo cannot turn into RGB.
fn decode_jpeg_turbo(bytes: &[u8], target: u32) -> Result<Option<RgbaImage>, MediaError> {
    use turbojpeg::{Colorspace, Image, PixelFormat, ScalingFactor};
    let err = |e: turbojpeg::Error| MediaError::Decode(format!("jpeg: {e}"));
    let mut dec = turbojpeg::Decompressor::new().map_err(err)?;
    let header = dec.read_header(bytes).map_err(err)?;
    check_dimensions(header.width as u64, header.height as u64)?;
    if matches!(header.colorspace, Colorspace::CMYK | Colorspace::YCCK) {
        return Ok(None);
    }
    let long = header.width.max(header.height);
    // The smallest scale whose long edge is still >= target.
    let eighths = (1..8).find(|&n| ScalingFactor::new(n, 8).scale(long) as u64 >= target as u64).unwrap_or(8);
    if matches!(eighths, 1 | 2 | 4 | 8) && jpeg_is_whole(bytes) {
        // The same pixels from Windows' faster build; whatever it does not take goes on below.
        // Windows fills in what a cut-off file lacks without a word, so those go on below too.
        if let Ok(Some(img)) = crate::wic::decode_jpeg(bytes, eighths) {
            return Ok(Some(img));
        }
    }
    let scale = if eighths == 8 { ScalingFactor::ONE } else { ScalingFactor::new(eighths, 8) };
    dec.set_scaling_factor(scale).map_err(err)?;
    let (w, h) = (scale.scale(header.width), scale.scale(header.height));
    // DCT scaling keeps a thumbnail of a huge photo small; only a full-size decode needs the guard.
    let _one_at_a_time = large_decode_guard(w as u64, h as u64);
    let mut image = Image { pixels: vec![0u8; w * h * 4], width: w, pitch: w * 4, height: h, format: PixelFormat::RGBA };
    dec.decompress(bytes, image.as_deref_mut()).map_err(err)?;
    RgbaImage::from_raw(w as u32, h as u32, image.pixels)
        .map(Some)
        .ok_or_else(|| MediaError::Decode("jpeg: bad dimensions".into()))
}

/// Whether the picture data runs to its end marker (a download that stopped halfway has none).
/// Anything may follow the marker: phones put a short film there.
fn jpeg_is_whole(bytes: &[u8]) -> bool {
    // Step over the segments before the picture data: an embedded thumbnail has its own end marker.
    let mut at = 2;
    loop {
        match bytes.get(at..at + 4) {
            Some(&[0xff, 0xff, ..]) => at += 1, // fill byte
            Some(&[0xff, marker, hi, lo]) => {
                at += 2 + u16::from_be_bytes([hi, lo]) as usize;
                if marker == 0xda {
                    break;
                }
            }
            _ => return false,
        }
    }
    bytes.get(at..).is_some_and(|data| data.windows(2).any(|p| p == [0xff, 0xd9]))
}

fn decode_jpeg_pure(bytes: &[u8], target: u32, orientation: u32) -> Result<(RgbaImage, u32), MediaError> {
    use jpeg_decoder::PixelFormat;
    let err = |e: &dyn std::fmt::Display| MediaError::Decode(format!("jpeg: {e}"));
    let mut dec = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    // Progressive JPEGs keep full-size coefficients even when scaled: check the header first.
    dec.read_info().map_err(|e| err(&e))?;
    let info = dec.info().ok_or_else(|| MediaError::Decode("jpeg: no header".into()))?;
    check_dimensions(info.width as u64, info.height as u64)?;
    dec.set_max_decoding_buffer_size(MAX_JPEG_BUFFER);
    let req = target.clamp(1, u16::MAX as u32) as u16;
    let (w, h) = dec.scale(req, req).map_err(|e| err(&e))?;
    let _one_at_a_time = large_decode_guard(w as u64, h as u64);
    let pixels = dec.decode().map_err(|e| err(&e))?;
    let fmt = dec.info().ok_or_else(|| MediaError::Decode("jpeg: no header".into()))?.pixel_format;
    let (w, h) = (w as u32, h as u32);
    let n = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity(n * 4);
    match fmt {
        PixelFormat::L8 if pixels.len() == n => {
            pixels.iter().for_each(|&g| out.extend_from_slice(&[g, g, g, 255]))
        }
        // 16-bit samples are big-endian; keep the high byte.
        PixelFormat::L16 if pixels.len() == n * 2 => pixels
            .chunks_exact(2)
            .for_each(|p| out.extend_from_slice(&[p[0], p[0], p[0], 255])),
        PixelFormat::RGB24 if pixels.len() == n * 3 => pixels
            .chunks_exact(3)
            .for_each(|p| out.extend_from_slice(&[p[0], p[1], p[2], 255])),
        // Adobe-style CMYK stores inverted ink values.
        PixelFormat::CMYK32 if pixels.len() == n * 4 => pixels.chunks_exact(4).for_each(|p| {
            let k = p[3] as u32;
            let f = |c: u8| ((c as u32 * k + 127) / 255) as u8;
            out.extend_from_slice(&[f(p[0]), f(p[1]), f(p[2]), 255])
        }),
        _ => return Err(MediaError::Decode("jpeg: unexpected pixel buffer size".into())),
    }
    let img = RgbaImage::from_raw(w, h, out).ok_or_else(|| MediaError::Decode("jpeg: bad dimensions".into()))?;
    Ok((img, orientation))
}

/// True when the main image's scan data is followed by an EOI marker. Header segments (including an
/// EXIF-embedded thumbnail, which has its own FFD9) are skipped by length, and bytes after the EOI
/// (motion-photo MP4s, vendor trailers, padding) are ignored.
pub(crate) fn has_eoi_after_scan_start(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || bytes[..2] != [0xff, 0xd8] {
        return false;
    }
    let mut i = 2;
    loop {
        // Find the next marker, tolerating 0xFF fill bytes.
        if i + 1 >= bytes.len() || bytes[i] != 0xff {
            return false;
        }
        while i + 1 < bytes.len() && bytes[i + 1] == 0xff {
            i += 1;
        }
        let Some(&m) = bytes.get(i + 1) else { return false };
        match m {
            0xda => {
                let Some(len) = bytes.get(i + 2..i + 4) else { return false };
                let start = i + 2 + u16::from_be_bytes([len[0], len[1]]) as usize;
                return bytes.get(start..).is_some_and(|d| d.windows(2).any(|w| w == [0xff, 0xd9]));
            }
            0x01 | 0xd0..=0xd8 => i += 2,
            0xd9 => return false, // EOI before any scan
            _ => {
                let Some(len) = bytes.get(i + 2..i + 4) else { return false };
                i += 2 + u16::from_be_bytes([len[0], len[1]]) as usize;
            }
        }
    }
}

/// The EXIF orientation of a file (JPEG, TIFF, ...) read from its container; 1 when none.
pub(crate) fn file_orientation(path: &Path) -> u32 {
    let Ok(file) = std::fs::File::open(path) else { return 1 };
    match exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)) {
        Ok(e) => e
            .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
            .filter(|o| (1..=8).contains(o))
            .unwrap_or(1),
        Err(exif::Error::NotFound(_)) => 1,
        Err(e) => {
            eprintln!("lumen: could not read the EXIF orientation of {}: {e}", path.display());
            1
        }
    }
}

pub(crate) fn exif_orientation(bytes: &[u8]) -> u32 {
    exif::Reader::new()
        .read_from_container(&mut Cursor::new(bytes))
        .ok()
        .and_then(|e| {
            e.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .and_then(|f| f.value.get_uint(0))
        })
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1)
}

fn decode_jxl(bytes: &[u8]) -> Result<RgbaImage, MediaError> {
    let err = |e: &dyn std::fmt::Display| MediaError::Decode(format!("jxl: {e}"));
    let image = jxl_oxide::JxlImage::builder().read(Cursor::new(bytes)).map_err(|e| err(&e))?;
    check_dimensions(image.width() as u64, image.height() as u64)?;
    // jxl-oxide renders the whole frame (with f32 buffers several times the RGBA size).
    let _one_at_a_time = large_decode_guard(image.width() as u64, image.height() as u64);
    let render = image.render_frame(0).map_err(|e| err(&e))?;
    let mut stream = render.stream(); // orientation applied
    let (w, h, ch) = (stream.width(), stream.height(), stream.channels() as usize);
    let mut samples = vec![0u8; (w as usize) * (h as usize) * ch];
    let written = stream.write_to_buffer(&mut samples[..]);
    if written != samples.len() {
        return Err(MediaError::Decode("jxl: short pixel buffer".into()));
    }
    let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
    match ch {
        1 => samples.iter().for_each(|&g| out.extend_from_slice(&[g, g, g, 255])),
        2 => samples.chunks_exact(2).for_each(|p| out.extend_from_slice(&[p[0], p[0], p[0], p[1]])),
        3 => samples.chunks_exact(3).for_each(|p| out.extend_from_slice(&[p[0], p[1], p[2], 255])),
        4 => out = samples,
        n => return Err(MediaError::Decode(format!("jxl: unsupported channel count {n}"))),
    }
    RgbaImage::from_raw(w, h, out).ok_or_else(|| MediaError::Decode("jxl: bad dimensions".into()))
}

/// Downscales so the long edge is at most `max_edge`; never upscales.
pub(crate) fn shrink_to_fit(img: RgbaImage, max_edge: u32, filter: FilterType) -> Result<RgbaImage, MediaError> {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if max_edge == 0 || w == 0 || h == 0 || long <= max_edge {
        return Ok(img);
    }
    let scale = max_edge as f64 / long as f64;
    let nw = ((w as f64 * scale).round() as u32).clamp(1, max_edge);
    let nh = ((h as f64 * scale).round() as u32).clamp(1, max_edge);
    let src = Image::from_vec_u8(w, h, img.into_raw(), PixelType::U8x4)
        .map_err(|e| MediaError::Decode(format!("resize: {e}")))?;
    let mut opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    if src.buffer().chunks_exact(4).all(|p| p[3] == 255) {
        // Nothing to weigh the colours by: a third of the work less.
        opts = opts.use_alpha(false);
    }
    let mut dst = vec![0u8; nw as usize * nh as usize * 4];
    let bands = if w as u64 * h as u64 >= SPLIT_PIXELS { RESIZE_THREADS.min(nh) } else { 1 };
    resize_in_bands(&src, &mut dst, (nw, nh), &opts, bands)?;
    RgbaImage::from_raw(nw, nh, dst).ok_or_else(|| MediaError::Decode("resize: bad dimensions".into()))
}

/// From this many pixels on, a resize is shared between [`RESIZE_THREADS`] threads.
const SPLIT_PIXELS: u64 = 4_000_000;
const RESIZE_THREADS: u32 = 4;

/// Resizes `src` into `dst` (`nw` x `nh` RGBA), each band of rows on its own thread. The filter
/// reads past a band's edge into the whole source, so there are no seams.
fn resize_in_bands(src: &Image, dst: &mut [u8], (nw, nh): (u32, u32), opts: &ResizeOptions, bands: u32) -> Result<(), MediaError> {
    let (w, h) = (src.width() as f64, src.height() as f64);
    let rows = nh.div_ceil(bands.max(1));
    let one = &|i: usize, part: &mut [u8]| -> Result<(), MediaError> {
        let first = i as u32 * rows;
        let count = rows.min(nh - first);
        let top = first as f64 * h / nh as f64;
        let height = (count as f64 * h / nh as f64).min(h - top);
        let mut out = Image::from_slice_u8(nw, count, part, PixelType::U8x4).map_err(|e| MediaError::Decode(format!("resize: {e}")))?;
        Resizer::new()
            .resize(src, &mut out, &opts.crop(0.0, top, w, height))
            .map_err(|e| MediaError::Decode(format!("resize: {e}")))
    };
    let mut parts = dst.chunks_mut(nw as usize * rows as usize * 4).enumerate();
    let Some((i, part)) = parts.next() else { return Ok(()) };
    std::thread::scope(|s| {
        let others: Vec<_> = parts.map(|(i, part)| s.spawn(move || one(i, part))).collect();
        let mut result = one(i, part);
        for t in others {
            result = result.and(t.join().unwrap_or_else(|_| Err(MediaError::Decode("resize: a thread panicked".into()))));
        }
        result
    })
}

/// Applies an EXIF orientation value (1-8) so the result displays upright. Other values are a no-op.
pub(crate) fn apply_orientation(img: RgbaImage, orientation: u32) -> RgbaImage {
    match orientation {
        2 => imageops::flip_horizontal(&img),
        3 => imageops::rotate180(&img),
        4 => imageops::flip_vertical(&img),
        5 => imageops::flip_horizontal(&imageops::rotate90(&img)),
        6 => imageops::rotate90(&img),
        7 => imageops::flip_horizontal(&imageops::rotate270(&img)),
        8 => imageops::rotate270(&img),
        _ => img,
    }
}

/// Encodes as JPEG, flattening alpha onto `bg`.
pub fn encode_jpeg(img: &RgbaImage, quality: u8, bg: [u8; 3]) -> Vec<u8> {
    // Opaque images (nearly all photos) go to the encoder as they are: no flattening pass.
    if img.as_raw().chunks_exact(4).all(|p| p[3] == 255) {
        match crate::wic::encode_jpeg(img, quality) {
            Ok(bytes) => return bytes,
            Err(e) => eprintln!("lumen: Windows could not encode a {}x{} image ({e:?})", img.width(), img.height()),
        }
        let (w, h) = (img.width() as usize, img.height() as usize);
        let image = turbojpeg::Image { pixels: img.as_raw().as_slice(), width: w, pitch: w * 4, height: h, format: turbojpeg::PixelFormat::RGBA };
        match turbojpeg::compress(image, quality as i32, turbojpeg::Subsamp::Sub2x2) {
            Ok(bytes) => return bytes.to_vec(),
            Err(e) => eprintln!("lumen: libjpeg-turbo could not encode a {w}x{h} image ({e})"),
        }
    }
    let mut rgb = Vec::with_capacity(img.as_raw().len() / 4 * 3);
    for p in img.pixels() {
        let a = p[3] as u32;
        for c in 0..3 {
            rgb.push(((p[c] as u32 * a + bg[c] as u32 * (255 - a) + 127) / 255) as u8);
        }
    }
    // libjpeg-turbo: several times faster than the pure-Rust encoder (previews, thumbnails).
    let (w, h) = (img.width() as usize, img.height() as usize);
    let image = turbojpeg::Image { pixels: &rgb[..], width: w, pitch: w * 3, height: h, format: turbojpeg::PixelFormat::RGB };
    match turbojpeg::compress(image, quality as i32, turbojpeg::Subsamp::Sub2x2) {
        Ok(bytes) => bytes.to_vec(),
        Err(e) => {
            eprintln!("lumen: libjpeg-turbo could not encode a {w}x{h} image ({e}); using the slower encoder");
            let mut out = Vec::new();
            // Encoding an in-memory RGB buffer of matching size cannot fail.
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                .encode(&rgb, img.width(), img.height(), image::ExtendedColorType::Rgb8)
                .expect("in-memory JPEG encode");
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::jpeg::JpegEncoder, DynamicImage, ExtendedColorType, Rgba};
    use std::time::Instant;

    fn pattern(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            Rgba([
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                ((x ^ y) & 0xff) as u8,
                if x < w / 2 { 255 } else { 128 },
            ])
        })
    }

    /// Photo-like enough for a codec test: no two rows alike, opaque.
    fn opaque(w: u32, h: u32) -> RgbaImage {
        let mut img = pattern(w, h);
        img.pixels_mut().for_each(|p| p[3] = 255);
        img
    }

    fn turbo_scaled(bytes: &[u8], eighths: usize) -> RgbaImage {
        use turbojpeg::{Image, PixelFormat, ScalingFactor};
        let mut dec = turbojpeg::Decompressor::new().unwrap();
        let header = dec.read_header(bytes).unwrap();
        let scale = if eighths == 8 { ScalingFactor::ONE } else { ScalingFactor::new(eighths, 8) };
        dec.set_scaling_factor(scale).unwrap();
        let (w, h) = (scale.scale(header.width), scale.scale(header.height));
        let mut image = Image { pixels: vec![0u8; w * h * 4], width: w, pitch: w * 4, height: h, format: PixelFormat::RGBA };
        dec.decompress(bytes, image.as_deref_mut()).unwrap();
        RgbaImage::from_raw(w as u32, h as u32, image.pixels).unwrap()
    }

    /// Different Windows versions may round a value the other way; nobody can see that.
    fn assert_same_picture(a: &RgbaImage, b: &RgbaImage, what: &str) {
        assert_eq!(a.dimensions(), b.dimensions(), "{what}");
        let worst = a.as_raw().iter().zip(b.as_raw()).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(worst <= 2, "{what}: differs by {worst}");
    }

    #[test]
    fn windows_decodes_jpegs_to_the_same_pixels() {
        let img = opaque(1003, 667);
        for (name, subsamp) in [("4:2:0", turbojpeg::Subsamp::Sub2x2), ("4:4:4", turbojpeg::Subsamp::None), ("grey", turbojpeg::Subsamp::Gray)] {
            let image = turbojpeg::Image { pixels: img.as_raw().as_slice(), width: 1003, pitch: 1003 * 4, height: 667, format: turbojpeg::PixelFormat::RGBA };
            let bytes = turbojpeg::compress(image, 90, subsamp).unwrap().to_vec();
            for eighths in [1, 2, 4, 8] {
                let ours = crate::wic::decode_jpeg(&bytes, eighths).unwrap().expect("taken by Windows");
                assert_same_picture(&ours, &turbo_scaled(&bytes, eighths), &format!("{name} at {eighths}/8"));
            }
        }
    }

    #[test]
    fn windows_encodes_jpegs_like_libjpeg_turbo() {
        let img = opaque(1003, 667);
        let image = turbojpeg::Image { pixels: img.as_raw().as_slice(), width: 1003, pitch: 1003 * 4, height: 667, format: turbojpeg::PixelFormat::RGBA };
        for quality in [80u8, 90, 95] {
            let ours = crate::wic::encode_jpeg(&img, quality).unwrap();
            let turbo = turbojpeg::compress(image, quality as i32, turbojpeg::Subsamp::Sub2x2).unwrap().to_vec();
            assert_same_picture(&turbo_scaled(&ours, 8), &turbo_scaled(&turbo, 8), &format!("quality {quality}"));
            assert!(ours.len().abs_diff(turbo.len()) * 20 < turbo.len(), "{} and {} bytes", ours.len(), turbo.len());
        }
    }

    #[test]
    fn a_cut_off_jpeg_is_not_left_to_windows() {
        assert!(crate::wic::decode_jpeg(b"not a jpeg", 8).is_err());
        let whole = jpeg_bytes(800, 600);
        assert!(jpeg_is_whole(&whole));
        assert!(jpeg_is_whole(&[&whole[..], b"a film after the photo"].concat()));
        assert!(!jpeg_is_whole(&whole[..whole.len() / 2]));
        assert!(!jpeg_is_whole(&whole[..20]));
        assert!(!jpeg_is_whole(b""));
        // The end marker of an embedded thumbnail is not the photo's.
        let thumb = [&[0xff, 0xd8, 0xff, 0xe1, 0, 6, 0xff, 0xd9, 0, 0][..], &whole[2..whole.len() / 2]].concat();
        assert!(!jpeg_is_whole(&thumb));
    }

    #[test]
    fn a_resize_shared_between_threads_has_no_seams() {
        let img = pattern(1501, 1103);
        let src = Image::from_vec_u8(1501, 1103, img.into_raw(), PixelType::U8x4).unwrap();
        for filter in [FilterType::Lanczos3, FilterType::Bilinear] {
            let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
            let size = (640u32, 470u32);
            let mut whole = vec![0u8; 640 * 470 * 4];
            resize_in_bands(&src, &mut whole, size, &opts, 1).unwrap();
            for bands in [3, 4, 470] {
                let mut shared = vec![0u8; whole.len()];
                resize_in_bands(&src, &mut shared, size, &opts, bands).unwrap();
                let worst = whole.iter().zip(&shared).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                assert!(worst <= 1, "{bands} bands differ by {worst}");
            }
        }
    }

    fn rgb_bytes(img: &RgbaImage) -> Vec<u8> {
        img.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect()
    }

    fn jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = pattern(w, h);
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 85)
            .encode(&rgb_bytes(&img), w, h, ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    /// Inserts an EXIF APP1 segment with the given orientation right after SOI.
    fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(b"MM\0\x2a\0\0\0\x08");
        payload.extend_from_slice(&[0, 1]); // one IFD entry
        payload.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
        payload.extend_from_slice(&orientation.to_be_bytes());
        payload.extend_from_slice(&[0, 0]);
        payload.extend_from_slice(&[0, 0, 0, 0]); // next IFD
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn jxl_bytes(w: u32, h: u32) -> Vec<u8> {
        use zune_core::{bit_depth::BitDepth, colorspace::ColorSpace, options::EncoderOptions};
        let data = rgb_bytes(&pattern(w, h));
        let opts = EncoderOptions::new(w as usize, h as usize, ColorSpace::RGB, BitDepth::Eight);
        let mut out = Vec::new();
        zune_jpegxl::JxlSimpleEncoder::new(&data, opts)
            .encode(&mut out)
            .unwrap();
        out
    }

    fn assert_fits(img: &RgbaImage, src_w: u32, src_h: u32, edge: u32, what: &str) {
        assert_eq!(img.width().max(img.height()), edge, "{what}: long edge");
        let expect_short =
            (src_w.min(src_h) as f64 * edge as f64 / src_w.max(src_h) as f64).round() as i64;
        let short = img.width().min(img.height()) as i64;
        assert!((short - expect_short).abs() <= 1, "{what}: aspect {short} vs {expect_short}");
    }

    #[test]
    fn thumbnail_respects_edge_for_each_format() {
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        let img = pattern(1200, 800);
        std::fs::write(p("a.jpg"), jpeg_bytes(1200, 800)).unwrap();
        DynamicImage::ImageRgba8(img.clone()).save(p("a.png")).unwrap();
        DynamicImage::ImageRgba8(img.clone()).save(p("a.webp")).unwrap();
        DynamicImage::ImageRgba8(img.clone()).save(p("a.gif")).unwrap();
        DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(img).to_rgb8()).save(p("a.bmp")).unwrap();
        std::fs::write(p("a.jxl"), jxl_bytes(1200, 800)).unwrap();
        for name in ["a.jpg", "a.png", "a.webp", "a.gif", "a.bmp", "a.jxl"] {
            let t = decode_thumbnail(&p(name), 256).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_fits(&t, 1200, 800, 256, name);
        }
        // Uppercase extension dispatches too.
        std::fs::copy(p("a.png"), p("B.PNG")).unwrap();
        assert!(decode_thumbnail(&p("B.PNG"), 256).is_ok());
    }

    #[test]
    fn content_wins_over_a_wrong_extension() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0\0"), Some("png"));
        assert_eq!(sniff(b"RIFF\x10\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(sniff(b"\0\0\0\x1cftypavif\0\0\0\0"), Some("avif"));
        assert_eq!(sniff(b"\0\0\0\x18ftypheic"), Some("heic"));
        assert_eq!(sniff(b"GIF89a"), Some("gif"));
        assert_eq!(sniff(b"II*\0\x08\0\0\0"), Some("tif"));
        assert_eq!(sniff(b"MM\0*\0\0\0\x08"), Some("tif"));
        assert_eq!(sniff(&[0, 0, 1, 0, 2, 0]), Some("ico"));
        assert_eq!(sniff(&[0, 0, 1, 0, 0, 0]), None);
        assert_eq!(sniff(b"DDS |\0\0\0"), Some("dds"));
        assert_eq!(sniff(b"hello"), None);
        assert_eq!(sniff(b""), None);
        // A JPEG named .png and a PNG named .jpg both decode.
        let dir = tempfile::tempdir().unwrap();
        let jpeg_as_png = dir.path().join("a.png");
        std::fs::write(&jpeg_as_png, jpeg_bytes(64, 48)).unwrap();
        assert_eq!(decode_thumbnail(&jpeg_as_png, 32).unwrap().width(), 32);
        let png_as_jpg = dir.path().join("b.jpg");
        pattern(40, 20).save_with_format(&png_as_jpg, image::ImageFormat::Png).unwrap();
        assert_eq!(decode_thumbnail(&png_as_jpg, 256).unwrap().dimensions(), (40, 20));
        let avif_as_jpeg = dir.path().join("c.jpeg");
        std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.avif"), &avif_as_jpeg).unwrap();
        assert!(decode_thumbnail(&avif_as_jpeg, 64).is_ok());
    }

    #[test]
    fn tiff_pages_orientation_and_icons() {
        let dir = tempfile::tempdir().unwrap();
        let tif = dir.path().join("s.tiff");
        std::fs::write(&tif, crate::wic::test_files::tiff(&[(8, 4, [250, 0, 0]), (5, 3, [0, 250, 0])], Some(6))).unwrap();
        // Orientation 6 on the first page: shown 4 x 8.
        assert_eq!(decode_for_display(&tif, 100).unwrap().dimensions(), (4, 8));
        assert_eq!(decode_thumbnail(&tif, 4).unwrap().dimensions(), (2, 4));
        let p2 = decode_page_for_display(&tif, 100, 1).unwrap();
        assert_eq!(p2.dimensions(), (5, 3));
        assert!(p2.get_pixel(0, 0)[1] > 200);
        assert!(matches!(decode_page_full(&tif, 5), Err(MediaError::NotFound(_))));
        let png = dir.path().join("a.png");
        pattern(4, 4).save(&png).unwrap();
        assert!(matches!(decode_page_full(&png, 1), Err(MediaError::NotFound(_))));
        let ico = dir.path().join("i.ico");
        std::fs::write(&ico, crate::wic::test_files::ico(&[16, 64])).unwrap();
        assert_eq!(decode_thumbnail(&ico, 480).unwrap().dimensions(), (64, 64));
        // A TIFF named .jpg still decodes (content first).
        let wrong = dir.path().join("w.jpg");
        std::fs::copy(&tif, &wrong).unwrap();
        assert_eq!(decode_thumbnail(&wrong, 100).unwrap().dimensions(), (4, 8));
    }

    #[test]
    fn raw_files_show_their_embedded_preview() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("DSC_0001.NEF");
        std::fs::write(&p, crate::raw_preview::tests::tiff_raw(6)).unwrap();
        // 64 x 48 preview, orientation 6 from the RAW's IFD0.
        assert_eq!(decode_thumbnail(&p, 32).unwrap().dimensions(), (24, 32));
        assert_eq!(decode_full(&p).unwrap().0.dimensions(), (48, 64));
        let c = dir.path().join("IMG_0001.CR3");
        std::fs::write(&c, crate::raw_preview::tests::cr3(1)).unwrap();
        assert_eq!(decode_for_display(&c, 4000).unwrap().dimensions(), (80, 60));
        assert!(matches!(decode_page_full(&c, 1), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn display_never_upscales() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("s.png");
        pattern(100, 60).save(&f).unwrap();
        let d = decode_for_display(&f, 4096).unwrap();
        assert_eq!((d.width(), d.height()), (100, 60));
        let d = decode_for_display(&f, 50).unwrap();
        assert_eq!((d.width(), d.height()), (50, 30));
    }

    #[test]
    fn jpeg_exif_orientation_6_is_rotated() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("o.jpg");
        std::fs::write(&f, with_orientation(&jpeg_bytes(400, 200), 6)).unwrap();
        let t = decode_thumbnail(&f, 256).unwrap();
        assert_eq!((t.width(), t.height()), (128, 256));
    }

    #[test]
    fn avif_thumbnail_via_wic() {
        let f = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.avif");
        let t = decode_thumbnail(&f, 256).unwrap();
        assert_eq!((t.width(), t.height()), (256, 192));
    }

    /// A 2x1 uncompressed RGB TIFF (red, green) with an EXIF-style Orientation tag.
    fn tiff_2x1(orientation: u16) -> Vec<u8> {
        let mut t: Vec<u8> = b"II* ".to_vec();
        t.extend(8u32.to_le_bytes());
        let entries: [(u16, u16, u32); 10] = [
            (256, 3, 2),        // ImageWidth
            (257, 3, 1),        // ImageLength
            (258, 3, 134),      // BitsPerSample -> offset (3 values)
            (259, 3, 1),        // Compression: none
            (262, 3, 2),        // Photometric: RGB
            (273, 4, 140),      // StripOffsets
            (274, 3, orientation as u32),
            (277, 3, 3),        // SamplesPerPixel
            (278, 3, 1),        // RowsPerStrip
            (279, 4, 6),        // StripByteCounts
        ];
        t.extend((entries.len() as u16).to_le_bytes());
        for (tag, kind, value) in entries {
            t.extend(tag.to_le_bytes());
            t.extend(kind.to_le_bytes());
            t.extend((if tag == 258 { 3u32 } else { 1u32 }).to_le_bytes());
            t.extend(value.to_le_bytes());
        }
        t.extend(0u32.to_le_bytes());
        assert_eq!(t.len(), 134);
        for _ in 0..3 {
            t.extend(8u16.to_le_bytes());
        }
        t.extend([255, 0, 0, 0, 255, 0]);
        t
    }

    #[test]
    fn tiff_decodes_through_wic_and_turns_upright() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("scan.tif");
        std::fs::write(&plain, tiff_2x1(1)).unwrap();
        let (img, o) = decode_full(&plain).unwrap();
        assert_eq!((img.width(), img.height(), o), (2, 1, 1));
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        let turned = dir.path().join("turned.tiff");
        std::fs::write(&turned, tiff_2x1(6)).unwrap();
        let (img, o) = decode_full(&turned).unwrap();
        assert_eq!((img.width(), img.height(), o), (1, 2, 6));
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(0, 1).0, [0, 255, 0, 255]);
        assert_eq!(crate::edit::export::header_size(&plain), Some((2, 1)));
    }

    #[test]
    fn orientation_transforms() {
        let img = pattern(4, 2);
        for o in [0, 1, 2, 3, 4, 9] {
            assert_eq!(apply_orientation(img.clone(), o).dimensions(), (4, 2), "o={o}");
        }
        for o in [5, 6, 7, 8] {
            assert_eq!(apply_orientation(img.clone(), o).dimensions(), (2, 4), "o={o}");
        }
        // 6 = rotate 90 clockwise: top-left moves to top-right.
        assert_eq!(apply_orientation(img.clone(), 6).get_pixel(1, 0), img.get_pixel(0, 0));
        // 8 = rotate 90 counter-clockwise: top-left moves to bottom-left.
        assert_eq!(apply_orientation(img.clone(), 8).get_pixel(0, 3), img.get_pixel(0, 0));
        // 5 = transpose: (x, y) -> (y, x).
        assert_eq!(apply_orientation(img.clone(), 5).get_pixel(1, 3), img.get_pixel(3, 1));
        // 7 = transverse: (x, y) -> (h-1-y, w-1-x).
        assert_eq!(apply_orientation(img.clone(), 7).get_pixel(0, 0), img.get_pixel(3, 1));
        // 2 = mirror horizontally; 4 = mirror vertically; 3 = rotate 180.
        assert_eq!(apply_orientation(img.clone(), 2).get_pixel(3, 0), img.get_pixel(0, 0));
        assert_eq!(apply_orientation(img.clone(), 4).get_pixel(0, 1), img.get_pixel(0, 0));
        assert_eq!(apply_orientation(img.clone(), 3).get_pixel(3, 1), img.get_pixel(0, 0));
    }

    #[test]
    #[cfg_attr(debug_assertions, ignore = "timing bound only meaningful in release")]
    fn huge_jpeg_thumbnail_is_fast() {
        let (w, h) = (12000u32, 8000u32);
        // Cheap-to-build 96 MP image: tile a small pattern.
        let tile = rgb_bytes(&pattern(240, 160));
        let mut buf = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            let row = (y % 160) as usize * 240 * 3;
            for _ in 0..(w / 240) {
                buf.extend_from_slice(&tile[row..row + 240 * 3]);
            }
        }
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode(&buf, w, h, ExtendedColorType::Rgb8)
            .unwrap();
        drop(buf);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("huge.jpg");
        std::fs::write(&f, &jpeg).unwrap();
        let t0 = Instant::now();
        let t = decode_thumbnail(&f, 256).unwrap();
        let dt = t0.elapsed();
        eprintln!("huge jpeg thumbnail: {dt:?}");
        assert_eq!(t.width().max(t.height()), 256);
        assert!(dt.as_secs_f64() < 1.5, "took {dt:?}");
    }

    #[test]
    fn truncated_jpeg_is_decode_error() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("t.jpg");
        std::fs::write(&f, &jpeg_bytes(1200, 800)[..1024]).unwrap();
        assert!(matches!(decode_thumbnail(&f, 256), Err(MediaError::Decode(_))));
        for ext in ["jpg", "png", "webp", "gif", "bmp", "jxl"] {
            let z = dir.path().join(format!("z.{ext}"));
            std::fs::write(&z, b"").unwrap();
            assert!(matches!(decode_thumbnail(&z, 256), Err(MediaError::Decode(_))), "{ext}");
        }
    }

    #[test]
    fn jpeg_missing_tail_is_decode_error_and_scaled_sizes_fit() {
        let dir = tempfile::tempdir().unwrap();
        let full = jpeg_bytes(1000, 700);
        let f = dir.path().join("tail.jpg");
        std::fs::write(&f, &full[..full.len() - 20]).unwrap();
        assert!(matches!(decode_thumbnail(&f, 100), Err(MediaError::Decode(_))));
        std::fs::write(&f, &full).unwrap();
        for edge in [1000, 999, 500, 130, 100, 7] {
            let t = decode_thumbnail(&f, edge).unwrap();
            assert_eq!(t.width().max(t.height()), edge.min(1000), "edge {edge}");
        }
    }

    #[test]
    fn jpeg_with_trailing_data_after_eoi_decodes() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("trail.jpg");
        let mut b = jpeg_bytes(400, 300);
        b.extend((0..4096u32).map(|i| (i * 31 % 251) as u8));
        b.extend_from_slice(&[0xff, 0xd9, 0x00, b'f', b't', b'y', b'p']);
        std::fs::write(&f, &b).unwrap();
        let t = decode_thumbnail(&f, 100).unwrap();
        assert_eq!(t.width().max(t.height()), 100);
    }

    #[test]
    fn truncated_jpeg_with_exif_thumbnail_is_decode_error() {
        let dir = tempfile::tempdir().unwrap();
        let thumb = jpeg_bytes(16, 16); // ends with its own FFD9
        let mut payload = b"Exif\x00\x00".to_vec();
        payload.extend_from_slice(&thumb);
        let main = jpeg_bytes(800, 600);
        let mut b = main[..2].to_vec();
        b.extend_from_slice(&[0xff, 0xe1]);
        b.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        b.extend_from_slice(&payload);
        b.extend_from_slice(&main[2..]);
        let f = dir.path().join("ok.jpg");
        std::fs::write(&f, &b).unwrap();
        assert!(decode_thumbnail(&f, 100).is_ok());
        let cut = dir.path().join("cut.jpg");
        std::fs::write(&cut, &b[..b.len() - 200]).unwrap();
        assert!(matches!(decode_thumbnail(&cut, 100), Err(MediaError::Decode(_))));
    }

    #[test]
    fn check_dimensions_caps_pixels() {
        assert!(check_dimensions(1, 1).is_ok());
        assert!(check_dimensions(20_000, 12_500).is_ok()); // exactly 250 MP
        assert!(check_dimensions(MAX_PIXELS, 1).is_ok());
        let too_big = |r: Result<(), MediaError>| matches!(r, Err(MediaError::Decode(m)) if m.contains("too large"));
        assert!(too_big(check_dimensions(20_000, 12_501)));
        assert!(too_big(check_dimensions(65_535, 65_535)));
        assert!(too_big(check_dimensions(u32::MAX as u64, u32::MAX as u64)));
        assert!(too_big(check_dimensions(u64::MAX, 2))); // overflow is "too large", not a panic
        assert!(matches!(check_dimensions(0, 10), Err(MediaError::Decode(_))));
        assert!(matches!(check_dimensions(10, 0), Err(MediaError::Decode(_))));
    }

    /// A valid baseline header whose SOF claims 65535x65535 (4.3 GP), with a tiny scan and EOI.
    fn oversized_jpeg_header() -> Vec<u8> {
        let mut b = jpeg_bytes(16, 16);
        // Patch the SOF0 frame size (marker FFC0, length, precision, then height, width).
        let sof = b.windows(2).position(|w| w == [0xff, 0xc0]).expect("baseline SOF0");
        b[sof + 5..sof + 9].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
        b
    }

    #[test]
    fn oversized_jpeg_header_is_rejected_before_allocating() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("bomb.jpg");
        std::fs::write(&f, oversized_jpeg_header()).unwrap();
        let t0 = Instant::now();
        for r in [decode_thumbnail(&f, 256), decode_for_display(&f, 4096)] {
            assert!(matches!(&r, Err(MediaError::Decode(m)) if m.contains("too large")), "{r:?}");
        }
        assert!(t0.elapsed().as_millis() < 500, "took {:?}", t0.elapsed());
    }

    #[test]
    fn missing_and_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.jpg");
        assert!(matches!(decode_thumbnail(&missing, 64), Err(MediaError::NotFound(_))));
        let f = dir.path().join("x.heic");
        std::fs::write(&f, b"x").unwrap();
        // Garbage HEIC reaches WIC: a broken tile (Decode), or the missing-extension prompt.
        assert!(matches!(
            decode_thumbnail(&f, 64),
            Err(MediaError::Decode(_) | MediaError::HeifExtensionMissing)
        ));
        let f = dir.path().join("x.txt");
        std::fs::write(&f, b"x").unwrap();
        assert!(matches!(decode_thumbnail(&f, 64), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn encode_jpeg_flattens_alpha() {
        let img = RgbaImage::from_pixel(2, 2, Rgba([255, 0, 0, 0]));
        let bg = [14, 14, 15];
        let bytes = encode_jpeg(&img, 90, bg);
        let back = image::load_from_memory(&bytes).unwrap().to_rgb8();
        for p in back.pixels() {
            for c in 0..3 {
                assert!((p[c] as i32 - bg[c] as i32).abs() <= 2, "{p:?}");
            }
        }
    }
}
