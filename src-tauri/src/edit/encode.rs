//! Output formats for edited images and their encoders.

use image::codecs::bmp::BmpEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};

use super::jxl_ffi;
use crate::error::MediaError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Jpeg,
    Png,
    Webp,
    /// WebP with the lossless (VP8L) bitstream: screenshots and UI art stay sharp.
    #[serde(rename = "webpLossless")]
    WebpLossless,
    Jxl,
    Bmp,
}

impl OutputFormat {
    /// Formats whose output keeps an alpha channel (the others are flattened onto white).
    pub fn keeps_alpha(self) -> bool {
        !matches!(self, OutputFormat::Jpeg | OutputFormat::Bmp)
    }

    /// Formats with a quality setting.
    pub fn is_lossy(self) -> bool {
        matches!(self, OutputFormat::Jpeg | OutputFormat::Webp | OutputFormat::Jxl)
    }
}

/// Metadata carried into the output. `exif` is raw TIFF bytes (starting `II*\0` or `MM\0*`).
/// Only JXL uses it at encode time; the other formats get it attached after encoding.
#[derive(Debug, Clone, Copy, Default)]
pub struct EncodeMeta<'a> {
    pub exif: Option<&'a [u8]>,
    pub icc: Option<&'a [u8]>,
    /// Threads the encoder may use (JXL); 0 or 1 is one.
    pub threads: usize,
}

/// The format an edit of a file with this extension is saved as; `None` when not editable.
pub fn default_format(ext: &str) -> Option<OutputFormat> {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jfif" | "heic" | "heif" | "avif" => Some(OutputFormat::Jpeg),
        "png" | "gif" => Some(OutputFormat::Png),
        "webp" => Some(OutputFormat::Webp),
        "jxl" => Some(OutputFormat::Jxl),
        "bmp" => Some(OutputFormat::Bmp),
        _ => None,
    }
}

/// Output file extension; a `.jpeg` source keeps its spelling.
pub fn output_extension(format: OutputFormat, source_ext: &str) -> &'static str {
    match format {
        OutputFormat::Jpeg if source_ext.eq_ignore_ascii_case("jpeg") => "jpeg",
        OutputFormat::Jpeg => "jpg",
        OutputFormat::Png => "png",
        OutputFormat::Webp | OutputFormat::WebpLossless => "webp",
        OutputFormat::Jxl => "jxl",
        OutputFormat::Bmp => "bmp",
    }
}

pub fn default_quality(format: OutputFormat) -> u8 {
    match format {
        OutputFormat::Jpeg => 92,
        OutputFormat::Png => 100,
        OutputFormat::Webp => 90,
        OutputFormat::WebpLossless => 100,
        OutputFormat::Jxl => 91,
        OutputFormat::Bmp => 100,
    }
}

const LOSSLESS_WEBP_EFFORT: f32 = 75.0;

/// JXL Butteraugli distance for a quality: `(100 − q) / 10 + 0.1` (100 → 0.1, 91 → 1.0).
pub fn jxl_distance(quality: u8) -> f32 {
    (100 - quality.min(100)) as f32 / 10.0 + 0.1
}

/// Encodes `img` in `format`. JPEG and BMP flatten alpha onto white. `quality` applies to JPEG,
/// WEBP and JXL; `meta` is only written for JXL.
pub fn encode(img: &RgbaImage, format: OutputFormat, quality: u8, meta: &EncodeMeta) -> Result<Vec<u8>, MediaError> {
    let (w, h) = img.dimensions();
    match format {
        OutputFormat::Jpeg => {
            let subsamp = if quality >= 90 { turbojpeg::Subsamp::None } else { turbojpeg::Subsamp::Sub2x2 };
            // Opaque pixels (nearly every photo) go to the encoder as they are: no RGB copy.
            let rgb;
            let image = if is_opaque(img) {
                turbojpeg::Image { pixels: img.as_raw().as_slice(), width: w as usize, pitch: w as usize * 4, height: h as usize, format: turbojpeg::PixelFormat::RGBA }
            } else {
                rgb = flatten_on_white(img);
                turbojpeg::Image { pixels: &rgb[..], width: w as usize, pitch: w as usize * 3, height: h as usize, format: turbojpeg::PixelFormat::RGB }
            };
            let out = turbojpeg::compress(image, quality as i32, subsamp)
                .map_err(|e| MediaError::Io(format!("encode JPEG: {e}")))?;
            Ok(out.to_vec())
        }
        OutputFormat::Png => {
            let mut out = Vec::new();
            // Very large images: the fast deflate level (the default one takes seconds there).
            let compression = if w as u64 * h as u64 > FAST_PNG_PIXELS { CompressionType::Fast } else { CompressionType::Default };
            let enc = PngEncoder::new_with_quality(&mut out, compression, PngFilter::Adaptive);
            let res = if is_opaque(img) {
                let rgb: Vec<u8> = img.as_raw().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
                enc.write_image(&rgb, w, h, ExtendedColorType::Rgb8)
            } else {
                enc.write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
            };
            res.map_err(|e| MediaError::Io(format!("encode PNG: {e}")))?;
            Ok(out)
        }
        OutputFormat::Webp => {
            // `Encoder::encode` is `encode_simple(false, q).unwrap()`; this reports the error instead.
            let out = webp::Encoder::from_rgba(img.as_raw(), w, h)
                .encode_simple(false, quality as f32)
                .map_err(|e| MediaError::Io(format!("encode WEBP: {e:?}")))?;
            Ok(out.to_vec())
        }
        OutputFormat::WebpLossless => {
            // Quality is libwebp's lossless effort here; 75 is cwebp's default (size vs time).
            let out = webp::Encoder::from_rgba(img.as_raw(), w, h)
                .encode_simple(true, LOSSLESS_WEBP_EFFORT)
                .map_err(|e| MediaError::Io(format!("encode WEBP: {e:?}")))?;
            Ok(out.to_vec())
        }
        OutputFormat::Jxl => jxl_ffi::encode_rgba(img, jxl_distance(quality), meta),
        OutputFormat::Bmp => {
            let rgb = flatten_on_white(img);
            let mut out = Vec::new();
            BmpEncoder::new(&mut out)
                .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                .map_err(|e| MediaError::Io(format!("encode BMP: {e}")))?;
            Ok(out)
        }
    }
}

/// Above this many pixels PNG uses the fast deflate level.
const FAST_PNG_PIXELS: u64 = 20_000_000;

/// True when every pixel is fully opaque.
pub fn is_opaque(img: &RgbaImage) -> bool {
    img.as_raw().chunks_exact(4).all(|p| p[3] == 255)
}

/// Composites RGBA onto white, returning packed RGB.
fn flatten_on_white(img: &RgbaImage) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(img.as_raw().len() / 4 * 3);
    for p in img.pixels() {
        let a = p[3] as u32;
        for c in 0..3 {
            rgb.push(((p[c] as u32 * a + 255 * (255 - a) + 127) / 255) as u8);
        }
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::io::Cursor;

    fn gradient(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255]))
    }

    /// Smooth gradient plus deterministic noise, like a photo.
    fn photo_like(w: u32, h: u32) -> RgbaImage {
        let mut seed = 0x2545_f491_u32;
        RgbaImage::from_fn(w, h, |x, y| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n = (seed % 24) as i32 - 12;
            let c = |base: u32| (base as i32 + n).clamp(0, 255) as u8;
            Rgba([c(x), c(y), c((x + y) / 2), 255])
        })
    }

    fn mean_abs_diff_rgb(a: &RgbaImage, b: &RgbaImage) -> f64 {
        let sum: u64 = a
            .pixels()
            .zip(b.pixels())
            .map(|(p, q)| (0..3).map(|c| (p[c] as i32 - q[c] as i32).unsigned_abs() as u64).sum::<u64>())
            .sum();
        sum as f64 / (a.width() as f64 * a.height() as f64 * 3.0)
    }

    fn no_meta() -> EncodeMeta<'static> {
        EncodeMeta::default()
    }

    /// Decodes JXL with jxl-oxide: (image handle, interleaved samples, channel count).
    fn decode_jxl(bytes: &[u8]) -> (jxl_oxide::JxlImage, Vec<u8>, usize) {
        let image = jxl_oxide::JxlImage::builder().read(Cursor::new(bytes)).expect("jxl parses");
        let render = image.render_frame(0).expect("jxl renders");
        let mut stream = render.stream();
        let ch = stream.channels() as usize;
        let mut samples = vec![0u8; stream.width() as usize * stream.height() as usize * ch];
        assert_eq!(stream.write_to_buffer(&mut samples[..]), samples.len());
        (image, samples, ch)
    }

    #[test]
    fn jpeg_roundtrip_dims_and_close() {
        let img = gradient(64, 48);
        let bytes = encode(&img, OutputFormat::Jpeg, 92, &no_meta()).unwrap();
        let back = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (64, 48));
        let diff = mean_abs_diff_rgb(&img, &back);
        assert!(diff < 3.0, "mean abs diff {diff}");
    }

    #[test]
    fn png_webp_jxl_keep_alpha() {
        let mut img = gradient(32, 32);
        img.put_pixel(0, 0, Rgba([10, 20, 30, 0]));
        for format in [OutputFormat::Png, OutputFormat::Webp] {
            let bytes = encode(&img, format, default_quality(format), &no_meta()).unwrap();
            let back = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(back.get_pixel(0, 0)[3], 0, "{format:?}");
            assert_eq!(back.get_pixel(5, 5)[3], 255, "{format:?}");
        }
        let bytes = encode(&img, OutputFormat::Jxl, 91, &no_meta()).unwrap();
        let (image, samples, ch) = decode_jxl(&bytes);
        assert_eq!((image.width(), image.height(), ch), (32, 32, 4));
        assert_eq!(samples[3], 0);
        assert_eq!(samples[(5 * 32 + 5) * 4 + 3], 255);
    }

    #[test]
    fn jpeg_and_bmp_flatten_onto_white() {
        let mut img = gradient(16, 16);
        img.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
        for (format, tolerance) in [(OutputFormat::Jpeg, 8), (OutputFormat::Bmp, 0)] {
            let bytes = encode(&img, format, default_quality(format), &no_meta()).unwrap();
            let back = image::load_from_memory(&bytes).unwrap().to_rgba8();
            let p = back.get_pixel(0, 0);
            for c in 0..3 {
                assert!(255 - p[c] as i32 <= tolerance, "{format:?} {p:?}");
            }
            assert_eq!(p[3], 255, "{format:?}");
        }
    }

    #[test]
    fn opaque_png_is_rgb_and_exact() {
        let img = photo_like(20, 10);
        let bytes = encode(&img, OutputFormat::Png, 100, &no_meta()).unwrap();
        let back = image::load_from_memory(&bytes).unwrap();
        assert_eq!(back.color(), image::ColorType::Rgb8);
        assert_eq!(back.to_rgba8(), img);
    }

    #[test]
    fn lossless_webp_is_exact() {
        let mut img = photo_like(40, 30);
        img.put_pixel(3, 3, Rgba([9, 8, 7, 0]));
        let bytes = encode(&img, OutputFormat::WebpLossless, 100, &no_meta()).unwrap();
        let back = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(back.get_pixel(3, 3)[3], 0);
        assert!(img.pixels().zip(back.pixels()).all(|(a, b)| a[3] == 0 || a == b), "lossless WebP must be exact");
    }

    #[test]
    fn jxl_threads_give_the_same_file() {
        let img = photo_like(300, 200);
        let one = encode(&img, OutputFormat::Jxl, 91, &no_meta()).unwrap();
        let many = encode(&img, OutputFormat::Jxl, 91, &EncodeMeta { threads: 6, ..no_meta() }).unwrap();
        let (_, a, _) = decode_jxl(&one);
        let (_, b, _) = decode_jxl(&many);
        let diff = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(diff <= 2, "max diff {diff}");
    }

    #[test]
    fn jxl_quality_maps_to_distance() {
        assert!((jxl_distance(100) - 0.1).abs() < 1e-6);
        assert!((jxl_distance(91) - 1.0).abs() < 1e-6);
        assert!((jxl_distance(50) - 5.1).abs() < 1e-6);
    }

    #[test]
    fn jxl_lossy_is_smaller_than_png() {
        let img = photo_like(256, 256);
        let jxl = encode(&img, OutputFormat::Jxl, 92, &no_meta()).unwrap();
        let png = encode(&img, OutputFormat::Png, 100, &no_meta()).unwrap();
        assert!(jxl.len() < png.len(), "jxl {} >= png {}", jxl.len(), png.len());
        // Opaque input: no alpha channel is written, and the image survives the round trip.
        let (image, samples, ch) = decode_jxl(&jxl);
        assert_eq!((image.width(), image.height(), ch), (256, 256, 3));
        let back = RgbaImage::from_fn(256, 256, |x, y| {
            let i = ((y * 256 + x) * 3) as usize;
            Rgba([samples[i], samples[i + 1], samples[i + 2], 255])
        });
        let diff = mean_abs_diff_rgb(&img, &back);
        assert!(diff < 4.0, "mean abs diff {diff}");
    }

    #[test]
    fn jxl_embeds_exif_and_icc() {
        let exif: &[u8] = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
        let reference = encode(&gradient(8, 8), OutputFormat::Jxl, 91, &no_meta()).unwrap();
        let mut icc = decode_jxl(&reference).0.rendered_icc();
        // libjxl stores a profile it can express as an enum (like plain sRGB) as that enum and
        // drops the bytes, so bend the shared parametric TRC (sRGB curve, gamma 2.4 → 2.0).
        let para = icc.windows(4).position(|t| t == b"para").expect("parametric TRC");
        icc[para + 12..para + 16].copy_from_slice(&0x0002_0000u32.to_be_bytes());
        let meta = EncodeMeta { exif: Some(exif), icc: Some(&icc), threads: 1 };
        let bytes = encode(&gradient(8, 8), OutputFormat::Jxl, 91, &meta).unwrap();
        let (image, _, _) = decode_jxl(&bytes);
        match image.aux_boxes().first_exif().unwrap() {
            jxl_oxide::AuxBoxData::Data(raw) => {
                assert_eq!(raw.tiff_header_offset(), 0);
                assert!(raw.payload().ends_with(exif), "{:?}", raw.payload());
            }
            other => panic!("no Exif box: {other:?}"),
        }
        assert_eq!(image.original_icc(), Some(&icc[..]));
    }

    #[test]
    fn default_format_table() {
        assert_eq!(default_format("jpg"), Some(OutputFormat::Jpeg));
        assert_eq!(default_format("JPEG"), Some(OutputFormat::Jpeg));
        assert_eq!(default_format("jfif"), Some(OutputFormat::Jpeg));
        assert_eq!(default_format("heic"), Some(OutputFormat::Jpeg));
        assert_eq!(default_format("heif"), Some(OutputFormat::Jpeg));
        assert_eq!(default_format("avif"), Some(OutputFormat::Jpeg));
        assert_eq!(default_format("png"), Some(OutputFormat::Png));
        assert_eq!(default_format("webp"), Some(OutputFormat::Webp));
        assert_eq!(default_format("jxl"), Some(OutputFormat::Jxl));
        assert_eq!(default_format("bmp"), Some(OutputFormat::Bmp));
        assert_eq!(default_format("gif"), Some(OutputFormat::Png));
        assert_eq!(default_format("mp4"), None);
        assert_eq!(default_format("mp3"), None);
        assert_eq!(default_format(""), None);
    }

    #[test]
    fn output_extension_keeps_jpeg_spelling() {
        assert_eq!(output_extension(OutputFormat::Jpeg, "jpeg"), "jpeg");
        assert_eq!(output_extension(OutputFormat::Jpeg, "jpg"), "jpg");
        assert_eq!(output_extension(OutputFormat::Jpeg, "heic"), "jpg");
        assert_eq!(output_extension(OutputFormat::Png, "gif"), "png");
        assert_eq!(output_extension(OutputFormat::Webp, "webp"), "webp");
        assert_eq!(output_extension(OutputFormat::WebpLossless, "png"), "webp");
        assert_eq!(output_extension(OutputFormat::Jxl, "jxl"), "jxl");
        assert_eq!(output_extension(OutputFormat::Bmp, "bmp"), "bmp");
    }

    #[test]
    fn format_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&OutputFormat::Jxl).unwrap(), "\"jxl\"");
        assert_eq!(serde_json::from_str::<OutputFormat>("\"webp\"").unwrap(), OutputFormat::Webp);
        assert_eq!(serde_json::from_str::<OutputFormat>("\"webpLossless\"").unwrap(), OutputFormat::WebpLossless);
    }

    /// Run: `cargo test --release --lib jpeg_24mp_encode_time -- --ignored --nocapture`
    #[test]
    #[ignore = "timing probe; meaningful only in release"]
    fn jpeg_24mp_encode_time() {
        let (w, h) = (6000, 4000);
        let mut seed = 0x2545_f491_u32;
        let img = RgbaImage::from_fn(w, h, |x, y| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n = (seed % 24) as i32 - 12;
            let c = |base: u32| (base as i32 + n).clamp(0, 255) as u8;
            Rgba([c(x * 255 / w), c(y * 255 / h), c((x + y) * 255 / (w + h)), 255])
        });
        let start = std::time::Instant::now();
        let bytes = encode(&img, OutputFormat::Jpeg, 92, &no_meta()).unwrap();
        println!("24 MP JPEG q92 encode: {:?}, {} bytes", start.elapsed(), bytes.len());
    }
}
