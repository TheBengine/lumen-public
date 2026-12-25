//! SVG and SVGZ, drawn in Rust with resvg. The webview never gets the SVG itself (scripts,
//! external references): Lumen renders pixels at the size they are shown, so icons stay crisp in
//! the grid and the viewer however small they are stored.
//!
//! Safety: only `data:` images inside the file are used; a reference to any other file or URL is
//! ignored (nothing is read or fetched). What a file may unpack to (gzip, pictures inside it) is
//! limited for the file as a whole (`Budget`). A few common Windows fonts are loaded once per run, for
//! `<text>`.
//!
//! No Tauri dependency.

use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use image::RgbaImage;
use resvg::usvg;

use crate::error::MediaError;

/// Long edge a rendering is never drawn above (the viewer zooms the picture past that).
const MAX_EDGE: u32 = 8192;
/// Largest SVG file read, and largest SVG an SVGZ may inflate to (real ones are rarely above a
/// few MB; deflate expands about 1000:1, so the inflated size is what is limited).
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The Windows fonts `<text>` is drawn with: the families SVGs name most and the generic ones
/// (serif, sans-serif, monospace). Reading every installed font would take seconds.
const FONT_FILES: &[&str] = &[
    "arial.ttf", "arialbd.ttf", "ariali.ttf", "times.ttf", "timesbd.ttf", "timesi.ttf", "cour.ttf", "courbd.ttf",
    "segoeui.ttf", "segoeuib.ttf", "verdana.ttf", "georgia.ttf", "tahoma.ttf", "calibri.ttf", "consola.ttf",
];

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into()).join("Fonts");
            for name in FONT_FILES {
                // A font that is not installed is simply not used.
                if let Ok(data) = std::fs::read(dir.join(name)) {
                    db.load_font_data(data);
                }
            }
            db.set_serif_family("Times New Roman");
            db.set_sans_serif_family("Arial");
            db.set_monospace_family("Courier New");
            Arc::new(db)
        })
        .clone()
}

fn options(budget: Arc<Budget>) -> usvg::Options<'static> {
    usvg::Options {
        // Relative references would be read from the current folder: never.
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, opts| match embedded(mime, data, opts, &budget) {
                Ok(kind) => kind,
                Err(e) => {
                    eprintln!("lumen: a picture inside an SVG is not drawn: {e}");
                    None
                }
            }),
            resolve_string: Box::new(|href: &str, _| {
                eprintln!("lumen: an SVG refers to {href}; it is not loaded");
                None
            }),
        },
        fontdb: fonts(),
        ..usvg::Options::default()
    }
}

const GZIP: [u8; 2] = [0x1f, 0x8b];
/// Most pixels one raster picture inside an SVG may have (the SVG itself is never drawn larger).
const EMBED_MAX_PIXELS: u64 = MAX_EDGE as u64 * MAX_EDGE as u64;

/// What one SVG file may unpack to, itself and every SVG and picture inside it (`data:` URIs,
/// nested or repeated by `<use>`) together: usvg inflates a gzipped `data:` SVG without a limit
/// and resvg decodes `data:` pictures of any size, so both pass through here first.
#[derive(Default)]
struct Budget {
    inflated: AtomicU64,
    pixels: AtomicU64,
}

impl Budget {
    /// SVGZ (gzip) inflated, never past what is left of `MAX_BYTES`.
    fn inflate(&self, gz: &[u8]) -> Result<Vec<u8>, MediaError> {
        use std::io::Read;
        let left = MAX_BYTES.saturating_sub(self.inflated.load(Ordering::Relaxed));
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .take(left + 1)
            .read_to_end(&mut out)
            .map_err(|e| MediaError::Decode(format!("svgz: {e}")))?;
        self.inflated.fetch_add(out.len() as u64, Ordering::Relaxed);
        if out.len() as u64 > left {
            return Err(MediaError::Decode(format!("svgz: unpacks to more than {MAX_BYTES} bytes, more than Lumen reads")));
        }
        // usvg would inflate a second layer itself, without a limit.
        if out.starts_with(&GZIP) {
            return Err(MediaError::Decode("svgz: gzip inside gzip".into()));
        }
        Ok(out)
    }

    /// SVG text: as stored, or inflated when it is gzipped.
    fn svg<'a>(&self, data: &'a [u8]) -> Result<Cow<'a, [u8]>, MediaError> {
        Ok(if data.starts_with(&GZIP) { Cow::Owned(self.inflate(data)?) } else { Cow::Borrowed(data) })
    }

    /// A `w x h` picture inside the SVG, before it is decoded.
    fn pixels(&self, w: u32, h: u32) -> Result<(), MediaError> {
        crate::decode::check_dimensions(w as u64, h as u64)?;
        let n = w as u64 * h as u64;
        if n > EMBED_MAX_PIXELS {
            return Err(MediaError::Decode(format!("{w}x{h} is larger than Lumen draws inside an SVG")));
        }
        if self.pixels.fetch_add(n, Ordering::Relaxed) + n > crate::decode::MAX_PIXELS {
            return Err(MediaError::Decode("the SVG holds more picture pixels than Lumen draws".into()));
        }
        Ok(())
    }
}

/// A `data:` URI's content as usvg's own resolver would take it (same types, same sniffing for
/// text/plain), with SVG inflated and picture sizes checked against `budget` first.
fn embedded(mime: &str, data: Arc<Vec<u8>>, opts: &usvg::Options, budget: &Budget) -> Result<Option<usvg::ImageKind>, MediaError> {
    use image::ImageFormat as F;
    let raster = match mime {
        "image/jpg" | "image/jpeg" => Some(F::Jpeg),
        "image/png" => Some(F::Png),
        "image/gif" => Some(F::Gif),
        "image/webp" => Some(F::WebP),
        "image/svg+xml" => None,
        "text/plain" => image::guess_format(&data).ok().filter(|f| matches!(f, F::Jpeg | F::Png | F::Gif | F::WebP)),
        _ => return Ok(None),
    };
    let Some(format) = raster else {
        let text = budget.svg(&data)?;
        return usvg::Tree::from_data_nested(&text, opts)
            .map(|t| Some(usvg::ImageKind::SVG(t)))
            .map_err(|e| MediaError::Decode(format!("svg: {e}")));
    };
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(data.as_slice()), format)
        .into_dimensions()
        .map_err(|e| MediaError::Decode(format!("{format:?}: {e}")))?;
    budget.pixels(w, h)?;
    Ok(Some(match format {
        F::Jpeg => usvg::ImageKind::JPEG(data),
        F::Png => usvg::ImageKind::PNG(data),
        F::Gif => usvg::ImageKind::GIF(data),
        _ => usvg::ImageKind::WEBP(data),
    }))
}

fn tree(path: &Path) -> Result<usvg::Tree, MediaError> {
    let len = std::fs::metadata(path)?.len();
    if len > MAX_BYTES {
        return Err(MediaError::Decode(format!("svg: {len} bytes is more than Lumen reads")));
    }
    let data = std::fs::read(path)?;
    let budget = Arc::new(Budget::default());
    let text = budget.svg(&data)?;
    usvg::Tree::from_data(&text, &options(budget.clone())).map_err(|e| MediaError::Decode(format!("svg: {e}")))
}

/// The size the SVG says it is (its width / height, else its viewBox), rounded up.
pub(crate) fn size(path: &Path) -> Result<(u32, u32), MediaError> {
    let s = tree(path)?.size();
    Ok((s.width().ceil().max(1.0) as u32, s.height().ceil().max(1.0) as u32))
}

/// The SVG drawn with its long edge at `target` px (`u32::MAX`: its own size), on transparency.
pub(crate) fn render(path: &Path, target: u32) -> Result<RgbaImage, MediaError> {
    let tree = tree(path)?;
    let s = tree.size();
    let long = s.width().max(s.height());
    let edge = if target == u32::MAX { long.ceil() as u32 } else { target }.clamp(1, MAX_EDGE);
    let scale = edge as f32 / long;
    let (w, h) = (((s.width() * scale).round() as u32).max(1), ((s.height() * scale).round() as u32).max(1));
    crate::decode::check_dimensions(w as u64, h as u64)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or_else(|| MediaError::Decode(format!("svg: no {w}x{h} canvas")))?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    RgbaImage::from_raw(w, h, pixmap.take_demultiplied()).ok_or_else(|| MediaError::Decode("svg: bad canvas".into()))
}

/// The part `x, y, w, h` of the SVG, in the pixels of its own size (`size`), drawn at that size:
/// a screenshot of a zoomed-in SVG is as sharp as the screen and not limited to `MAX_EDGE`.
pub(crate) fn render_part(path: &Path, x: u32, y: u32, w: u32, h: u32) -> Result<RgbaImage, MediaError> {
    crate::decode::check_dimensions(w as u64, h as u64)?;
    let tree = tree(path)?;
    let s = tree.size();
    let (sw, sh) = (s.width().ceil().max(1.0), s.height().ceil().max(1.0));
    let (kx, ky) = (sw / s.width(), sh / s.height());
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or_else(|| MediaError::Decode(format!("svg: no {w}x{h} canvas")))?;
    let at = resvg::tiny_skia::Transform::from_scale(kx, ky).post_translate(-(x as f32), -(y as f32));
    resvg::render(&tree, at, &mut pixmap.as_mut());
    RgbaImage::from_raw(w, h, pixmap.take_demultiplied()).ok_or_else(|| MediaError::Decode("svg: bad canvas".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12" viewBox="0 0 24 12">
        <rect x="0" y="0" width="12" height="12" fill="#ff0000"/></svg>"##;

    #[test]
    fn renders_at_the_size_asked_and_keeps_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("icon.svg");
        std::fs::write(&p, ICON).unwrap();
        assert_eq!(size(&p).unwrap(), (24, 12));
        let big = render(&p, 480).unwrap();
        assert_eq!(big.dimensions(), (480, 240));
        assert_eq!(big.get_pixel(10, 10).0, [255, 0, 0, 255]);
        assert_eq!(big.get_pixel(470, 10).0[3], 0);
        assert_eq!(render(&p, u32::MAX).unwrap().dimensions(), (24, 12));
    }

    #[test]
    fn svgz_and_view_box_only() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.svgz");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 60"/>"#).unwrap();
        std::fs::write(&p, gz.finish().unwrap()).unwrap();
        assert_eq!(size(&p).unwrap(), (30, 60));
    }

    /// A gzipped 4x4 SVG padded with a comment of `pad` bytes.
    fn gz_svg(pad: u64) -> Vec<u8> {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><!--"#).unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..pad / chunk.len() as u64 {
            gz.write_all(&chunk).unwrap();
        }
        gz.write_all(&chunk[..(pad % chunk.len() as u64) as usize]).unwrap();
        gz.write_all(b"--></svg>").unwrap();
        gz.finish().unwrap()
    }

    /// A `data:` URI with every byte percent-encoded.
    fn data_uri(mime: &str, bytes: &[u8]) -> String {
        bytes.iter().fold(format!("data:{mime},"), |mut s, b| {
            s.push_str(&format!("%{b:02X}"));
            s
        })
    }

    /// An SVG holding one `<image>` per href.
    fn holding(dir: &Path, hrefs: &[String]) -> std::path::PathBuf {
        let images: String = hrefs.iter().map(|h| format!(r#"<image width="4" height="4" href="{h}"/>"#)).collect();
        let p = dir.join("logo.svg");
        std::fs::write(&p, format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">{images}</svg>"#)).unwrap();
        p
    }

    fn images_in(g: &usvg::Group) -> usize {
        g.children()
            .iter()
            .map(|n| match n {
                usvg::Node::Group(g) => images_in(g),
                usvg::Node::Image(_) => 1,
                _ => 0,
            })
            .sum()
    }

    #[test]
    fn svgz_bombs_are_refused_before_they_fill_memory() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("logo.svgz");
        // A valid SVG padded with a comment that unpacks past the limit (the file stays small).
        let bytes = gz_svg(MAX_BYTES);
        assert!(bytes.len() < 1024 * 1024, "{} bytes", bytes.len());
        std::fs::write(&p, bytes).unwrap();
        match size(&p) {
            Err(MediaError::Decode(m)) => assert!(m.contains("more than"), "{m}"),
            other => panic!("{other:?}"),
        }
        // Gzip inside gzip: usvg would inflate the inner layer itself, with no limit.
        use std::io::Write;
        let mut twice = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        twice.write_all(&gz_svg(16)).unwrap();
        std::fs::write(&p, twice.finish().unwrap()).unwrap();
        match size(&p) {
            Err(MediaError::Decode(m)) => assert!(m.contains("gzip inside gzip"), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_gzipped_svg_inside_a_plain_svg_shares_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        // A small one is drawn, as image/svg+xml and as text/plain.
        let small = data_uri("image/svg+xml", &gz_svg(16));
        let p = holding(dir.path(), &[small.clone(), data_uri("text/plain", &gz_svg(16))]);
        assert_eq!(images_in(tree(&p).unwrap().root()), 2);
        // A bomb in a small logo.svg is refused and the file itself still opens; the inflating it
        // took counts, so the same bomb repeated (or a later one) cannot make Lumen inflate again.
        let bomb = data_uri("image/svg+xml", &gz_svg(MAX_BYTES));
        let p = holding(dir.path(), &[small.clone(), bomb.clone(), bomb, small.clone()]);
        assert_eq!(images_in(tree(&p).unwrap().root()), 1);
        // Two that fit alone but not together: the limit is for the file, not each picture.
        let half = data_uri("image/svg+xml", &gz_svg(MAX_BYTES / 2 + 1024));
        let p = holding(dir.path(), &[half.clone(), half]);
        assert_eq!(images_in(tree(&p).unwrap().root()), 1);
    }

    /// A real 2x2 PNG whose header then claims `w x h`.
    fn png_claiming(w: u32, h: u32) -> Vec<u8> {
        let mut b = Vec::new();
        image::RgbaImage::new(2, 2).write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png).unwrap();
        b[16..20].copy_from_slice(&w.to_be_bytes());
        b[20..24].copy_from_slice(&h.to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(&b[12..29]);
        b[29..33].copy_from_slice(&crc.sum().to_be_bytes());
        b
    }

    #[test]
    fn pictures_inside_an_svg_are_measured_before_they_are_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let fine = data_uri("image/png", &png_claiming(2, 2));
        let p = holding(dir.path(), &[fine.clone(), data_uri("text/plain", &png_claiming(2, 2))]);
        assert_eq!(images_in(tree(&p).unwrap().root()), 2);
        assert_eq!(render(&p, 4).unwrap().dimensions(), (4, 4));
        // 20000 x 20000 (1.6 GB once decoded), named or sniffed: left out before resvg decodes it.
        let huge = [data_uri("image/png", &png_claiming(20_000, 20_000)), data_uri("text/plain", &png_claiming(20_000, 20_000))];
        let p = holding(dir.path(), &[huge[0].clone(), huge[1].clone(), fine]);
        assert_eq!(images_in(tree(&p).unwrap().root()), 1);
        assert_eq!(render(&p, 4).unwrap().dimensions(), (4, 4));
        // Each fits, all together do not.
        let big = data_uri("image/png", &png_claiming(8192, 8192));
        let p = holding(dir.path(), &vec![big; 5]);
        assert_eq!(images_in(tree(&p).unwrap().root()), 3);
    }

    #[test]
    fn a_part_is_drawn_at_full_size_beyond_the_render_limit() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("map.svg");
        std::fs::write(
            &p,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="20000" height="100">
            <rect width="10000" height="100" fill="#0000ff"/><rect x="10000" width="10000" height="100" fill="#ff0000"/></svg>"##,
        )
        .unwrap();
        assert_eq!(size(&p).unwrap(), (20000, 100));
        let right = render_part(&p, 15000, 0, 40, 20).unwrap();
        assert_eq!(right.dimensions(), (40, 20));
        assert_eq!(right.get_pixel(5, 5).0, [255, 0, 0, 255]);
        // Across the edge between the halves: the part is where it says, not shifted or scaled.
        let edge = render_part(&p, 9990, 0, 20, 10).unwrap();
        assert_eq!(edge.get_pixel(5, 5).0, [0, 0, 255, 255]);
        assert_eq!(edge.get_pixel(15, 5).0, [255, 0, 0, 255]);
    }

    #[test]
    fn text_is_drawn_with_windows_fonts() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("label.svg");
        std::fs::write(
            &p,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="30"><text x="2" y="24" font-family="sans-serif" font-size="24" fill="black">Lumen</text></svg>"#,
        )
        .unwrap();
        let img = render(&p, 80).unwrap();
        let inked = img.pixels().filter(|p| p.0[3] > 0).count();
        if !fonts().is_empty() {
            assert!(inked > 50, "only {inked} pixels drawn");
        }
    }

    #[test]
    fn other_files_are_never_read() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 255, 0, 255])).save(&secret).unwrap();
        let p = dir.path().join("hostile.svg");
        let href = secret.to_string_lossy().replace('\\', "/");
        std::fs::write(
            &p,
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4">
                <image width="4" height="4" xlink:href="{href}"/><image width="4" height="4" href="https://example.invalid/x.png"/></svg>"#
            ),
        )
        .unwrap();
        let img = render(&p, 4).unwrap();
        assert_eq!(img.get_pixel(1, 1).0[3], 0, "the referenced file was drawn");
        std::fs::write(&p, "<svg").unwrap();
        assert!(matches!(render(&p, 10), Err(MediaError::Decode(_))));
    }
}
