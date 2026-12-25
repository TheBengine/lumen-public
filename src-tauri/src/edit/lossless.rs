//! Lossless JPEG rotate, flip and crop: rearranges and cuts the DCT blocks (libjpeg-turbo's
//! transform) instead of decoding and re-encoding, so the saved copy loses nothing.
//!
//! A crop can only start on an MCU boundary (8 or 16 px), so its left and top edges move out to
//! the boundary before (at most 15 px more picture); the right and bottom edges stay exact.
//!
//! The recipe's rotate, flipH and flipV apply after the EXIF orientation, so the total operation
//! on the stored pixels is `flipV . flipH . rotate . exif`, one of the 8 dihedral operations.

use turbojpeg::{Transform, TransformCrop, TransformOp};

use super::encode::OutputFormat;
use super::metadata::{apply_mode_to_jpeg, fix_jpeg_xmp, patch_exif, MetadataMode};
use super::geometry::{constrain_crop, snap_crop};
use super::recipe::{Rect, Recipe};
use crate::error::MediaError;

#[derive(Debug)]
pub enum LosslessResult {
    /// `edge_moved`: how far (px) a crop's left or top edge moved out to the MCU grid.
    Done { bytes: Vec<u8>, edge_moved: u32 },
    /// The image size is not a multiple of the MCU, so an edge would be cropped or smeared.
    NotPerfect,
}

/// True when the output can be made by the lossless path: JPEG to JPEG, crop (unstraightened),
/// rotate and flip only, and no explicit quality (which asks for a re-encode).
pub fn lossless_eligible(recipe: &Recipe, source_ext: &str, format: OutputFormat, quality_overridden: bool) -> bool {
    let jpeg_source = ["jpg", "jpeg", "jfif"].iter().any(|e| source_ext.eq_ignore_ascii_case(e));
    jpeg_source && format == OutputFormat::Jpeg && recipe.is_crop_rotate_flip_only() && !quality_overridden
}

/// The crop region in the transformed image (`wp`×`hp`, what the editor shows) for libjpeg-turbo:
/// the recipe's crop on the pixel grid as the render path makes it, its left and top edges moved
/// out to a multiple of `align`. None for no crop. Also how far an edge moved.
pub fn crop_region(recipe: &Recipe, wp: u32, hp: u32, align: u32) -> Option<(TransformCrop, u32)> {
    if recipe.crop == Rect::default() {
        return None;
    }
    let k = snap_crop(constrain_crop(recipe.crop, wp as f64, hp as f64, 0.0), wp, hp);
    let x0 = (k.x * wp as f64).round() as u32;
    let y0 = (k.y * hp as f64).round() as u32;
    let w = ((k.w * wp as f64).round() as u32).max(1);
    let h = ((k.h * hp as f64).round() as u32).max(1);
    if (x0, y0, w, h) == (0, 0, wp, hp) {
        return None;
    }
    let align = align.max(1);
    let (sx, sy) = (x0 - x0 % align, y0 - y0 % align);
    let region = TransformCrop { x: sx as usize, y: sy as usize, width: Some((x0 + w - sx) as usize), height: Some((y0 + h - sy) as usize) };
    Some((region, (x0 - sx).max(y0 - sy)))
}

fn transposes(op: TransformOp) -> bool {
    matches!(op, TransformOp::Rot90 | TransformOp::Rot270 | TransformOp::Transpose | TransformOp::Transverse)
}

/// A dihedral operation as a 2x2 matrix on (x, y) with y pointing down. Rot90 is clockwise,
/// so (1, 0) -> (0, 1).
type Mat = [[i8; 2]; 2];

const IDENTITY: Mat = [[1, 0], [0, 1]];
const HFLIP: Mat = [[-1, 0], [0, 1]];
const VFLIP: Mat = [[1, 0], [0, -1]];
const ROT90: Mat = [[0, -1], [1, 0]];
const ROT180: Mat = [[-1, 0], [0, -1]];
const ROT270: Mat = [[0, 1], [-1, 0]];
const TRANSPOSE: Mat = [[0, 1], [1, 0]];
const TRANSVERSE: Mat = [[0, -1], [-1, 0]];

/// `a` applied after `b`.
fn mul(a: Mat, b: Mat) -> Mat {
    let mut m = [[0i8; 2]; 2];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = a[i][0] * b[0][j] + a[i][1] * b[1][j];
        }
    }
    m
}

/// The matrix `decode::apply_orientation` implements for EXIF orientation 1-8 (anything else is 1).
fn exif_matrix(orientation: u32) -> Mat {
    match orientation {
        2 => HFLIP,
        3 => ROT180,
        4 => VFLIP,
        5 => mul(HFLIP, ROT90),
        6 => ROT90,
        7 => mul(HFLIP, ROT270),
        8 => ROT270,
        _ => IDENTITY,
    }
}

fn to_op(m: Mat) -> TransformOp {
    match m {
        IDENTITY => TransformOp::None,
        HFLIP => TransformOp::Hflip,
        VFLIP => TransformOp::Vflip,
        ROT90 => TransformOp::Rot90,
        ROT180 => TransformOp::Rot180,
        ROT270 => TransformOp::Rot270,
        TRANSPOSE => TransformOp::Transpose,
        TRANSVERSE => TransformOp::Transverse,
        _ => unreachable!("products of dihedral matrices are dihedral"),
    }
}

/// The single libjpeg-turbo operation on the stored pixels equal to EXIF orientation, then the
/// recipe's rotate, flipH and flipV.
fn compose(exif_orientation: u32, recipe: &Recipe) -> Result<TransformOp, MediaError> {
    let rotate = match recipe.rotate {
        0 => IDENTITY,
        90 => ROT90,
        180 => ROT180,
        270 => ROT270,
        other => return Err(MediaError::Unsupported(format!("rotate {other} is not a multiple of 90"))),
    };
    let mut m = mul(rotate, exif_matrix(exif_orientation));
    if recipe.flip_h {
        m = mul(HFLIP, m);
    }
    if recipe.flip_v {
        m = mul(VFLIP, m);
    }
    Ok(to_op(m))
}

/// Applies the recipe's rotate, flip and crop to JPEG `data` without re-encoding. EXIF is kept,
/// with Orientation reset to 1 (in XMP too) and the dimensions updated; other metadata is copied
/// as `metadata` says.
pub fn transform_jpeg(data: &[u8], exif_orientation: u32, recipe: &Recipe, metadata: MetadataMode) -> Result<LosslessResult, MediaError> {
    let op = compose(exif_orientation, recipe)?;
    // `Transform` is #[non_exhaustive], so set the fields after construction.
    let mut t = Transform::op(op);
    t.perfect = true;
    t.copy_none = false;
    let mut edge_moved = 0;
    if recipe.crop != Rect::default() {
        let src = turbojpeg::read_header(data).map_err(|e| MediaError::Decode(format!("jpeg header: {e}")))?;
        let (w, h) = (src.width as u32, src.height as u32);
        let (wp, hp) = if transposes(op) { (h, w) } else { (w, h) };
        // turbojpeg checks the crop against the source's MCU; a transposed one swaps its sides, so
        // the larger side fits both.
        let align = src.subsamp.mcu_width().max(src.subsamp.mcu_height()) as u32;
        if let Some((region, moved)) = crop_region(recipe, wp, hp, align) {
            t.crop = Some(region);
            edge_moved = moved;
        }
    }
    let out = match turbojpeg::transform(&t, data) {
        Ok(out) => out.to_vec(),
        // libjpeg-turbo reports a TJXOPT_PERFECT failure only as the message "Transform is not
        // perfect" (tj3Transform THROW); the crate wraps it in TurboJpegError(String) with no
        // error code, so match on the message.
        Err(turbojpeg::Error::TurboJpegError(msg)) if msg.contains("not perfect") => {
            return Ok(LosslessResult::NotPerfect)
        }
        Err(e) => return Err(MediaError::Io(format!("lossless JPEG transform: {e}"))),
    };
    let header = turbojpeg::read_header(&out)
        .map_err(|e| MediaError::Io(format!("read transformed JPEG header: {e}")))?;
    fix_exif(out, header.width as u32, header.height as u32, metadata).map(|bytes| LosslessResult::Done { bytes, edge_moved })
}

/// Resets Orientation and dimensions in the copied EXIF APP1. Malformed EXIF is dropped.
fn fix_exif(bytes: Vec<u8>, width: u32, height: u32, metadata: MetadataMode) -> Result<Vec<u8>, MediaError> {
    use img_parts::jpeg::Jpeg;
    use img_parts::{Bytes, ImageEXIF};

    let mut jpeg = Jpeg::from_bytes(Bytes::from(bytes))
        .map_err(|e| MediaError::Io(format!("parse transformed JPEG: {e}")))?;
    // `img-parts` returns EXIF without the `Exif\0\0` header, i.e. raw TIFF bytes.
    let Some(tiff) = jpeg.exif() else {
        fix_jpeg_xmp(&mut jpeg, true);
        apply_mode_to_jpeg(&mut jpeg, metadata);
        return Ok(jpeg.encoder().bytes().to_vec());
    };
    let patched = patch_exif(&tiff, width, height);
    if patched.is_none() {
        eprintln!("lumen: malformed EXIF in lossless output; dropped with the XMP");
    }
    fix_jpeg_xmp(&mut jpeg, patched.is_some());
    jpeg.set_exif(patched.map(Bytes::from));
    apply_mode_to_jpeg(&mut jpeg, metadata);
    Ok(jpeg.encoder().bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::apply_orientation;
    use image::{imageops, Rgba, RgbaImage};
    use img_parts::jpeg::Jpeg;
    use img_parts::{Bytes, ImageEXIF};

    fn recipe(rotate: u16, flip_h: bool, flip_v: bool) -> Recipe {
        Recipe { rotate, flip_h, flip_v, ..Recipe::default() }
    }

    /// The imageops equivalent of a libjpeg-turbo operation.
    fn apply_op(img: &RgbaImage, op: TransformOp) -> RgbaImage {
        match op {
            TransformOp::None => img.clone(),
            TransformOp::Hflip => imageops::flip_horizontal(img),
            TransformOp::Vflip => imageops::flip_vertical(img),
            TransformOp::Transpose => imageops::flip_horizontal(&imageops::rotate90(img)),
            TransformOp::Transverse => imageops::flip_vertical(&imageops::rotate90(img)),
            TransformOp::Rot90 => imageops::rotate90(img),
            TransformOp::Rot180 => imageops::rotate180(img),
            TransformOp::Rot270 => imageops::rotate270(img),
            _ => unreachable!(),
        }
    }

    fn compress_444(rgb: &[u8], w: u32, h: u32) -> Vec<u8> {
        let image = turbojpeg::Image {
            pixels: rgb,
            width: w as usize,
            pitch: w as usize * 3,
            height: h as usize,
            format: turbojpeg::PixelFormat::RGB,
        };
        turbojpeg::compress(image, 90, turbojpeg::Subsamp::None).unwrap().to_vec()
    }

    /// Detailed, noisy 4:4:4 JPEG (decoders agree closely when chroma is not subsampled).
    fn noisy_jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut seed = 12345u32;
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seed >> 24) as u8 / 16;
                rgb.extend_from_slice(&[
                    (x * 255 / w) as u8 / 2 + n,
                    (y * 255 / h) as u8 / 2 + n,
                    (((x / 4) ^ (y / 4)) * 16) as u8 / 2 + n,
                ]);
            }
        }
        compress_444(&rgb, w, h)
    }

    fn decode(bytes: &[u8]) -> RgbaImage {
        image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).unwrap().to_rgba8()
    }

    /// Decoded with libjpeg-turbo, whose IDCT is the one that wrote the transformed blocks.
    fn decode_tj(bytes: &[u8]) -> RgbaImage {
        let img = turbojpeg::decompress(bytes, turbojpeg::PixelFormat::RGBA).unwrap();
        RgbaImage::from_raw(img.width as u32, img.height as u32, img.pixels).unwrap()
    }

    fn max_diff(a: &RgbaImage, b: &RgbaImage) -> u8 {
        assert_eq!(a.dimensions(), b.dimensions());
        a.pixels().zip(b.pixels()).flat_map(|(p, q)| (0..3).map(move |c| p[c].abs_diff(q[c]))).max().unwrap()
    }

    fn exif_of(jpeg: &[u8]) -> Option<Vec<u8>> {
        Jpeg::from_bytes(Bytes::copy_from_slice(jpeg)).unwrap().exif().map(|b| b.to_vec())
    }

    fn orientation_of(jpeg: &[u8]) -> Option<u32> {
        let tiff = exif_of(jpeg)?;
        let exif = exif::Reader::new().read_raw(tiff).ok()?;
        exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?.value.get_uint(0)
    }

    #[test]
    fn dihedral_composition_table() {
        // 3x2 image, every pixel distinct.
        let img = RgbaImage::from_fn(3, 2, |x, y| Rgba([(x * 10 + y) as u8, 1, 2, 255]));
        for orientation in 1..=8u32 {
            for rotate in [0u16, 90, 180, 270] {
                for (fh, fv) in [(false, false), (true, false), (false, true), (true, true)] {
                    let r = recipe(rotate, fh, fv);
                    let mut want = apply_orientation(img.clone(), orientation);
                    want = match rotate {
                        90 => imageops::rotate90(&want),
                        180 => imageops::rotate180(&want),
                        270 => imageops::rotate270(&want),
                        _ => want,
                    };
                    if fh {
                        want = imageops::flip_horizontal(&want);
                    }
                    if fv {
                        want = imageops::flip_vertical(&want);
                    }
                    let got = apply_op(&img, compose(orientation, &r).unwrap());
                    assert_eq!(got, want, "exif {orientation} rotate {rotate} flipH {fh} flipV {fv}");
                }
            }
        }
    }

    fn cropped(r: Recipe, crop: Rect) -> Recipe {
        Recipe { crop, ..r }
    }

    #[test]
    fn crop_region_moves_only_the_left_and_top_edges_to_the_grid() {
        let r = cropped(Recipe::default(), Rect { x: 0.3, y: 0.25, w: 0.5, h: 0.5 });
        // x0 = 19, y0 = 12, 32 × 24 → from (16, 8): 35 × 28, edges moved 3 and 4 px.
        let (region, moved) = crop_region(&r, 64, 48, 8).unwrap();
        assert_eq!((region.x, region.y, region.width, region.height, moved), (16, 8, Some(35), Some(28), 4));
        let aligned = cropped(Recipe::default(), Rect { x: 0.25, y: 1.0 / 3.0, w: 0.5, h: 0.5 });
        let (region, moved) = crop_region(&aligned, 64, 48, 16).unwrap();
        assert_eq!((region.x, region.y, region.width, region.height, moved), (16, 16, Some(32), Some(24), 0));
        assert!(crop_region(&Recipe::default(), 64, 48, 8).is_none());
    }

    #[test]
    fn crop_rotate_flip_is_eligible_but_straighten_and_light_are_not() {
        let crop = cropped(recipe(90, true, false), Rect { x: 0.1, y: 0.1, w: 0.5, h: 0.5 });
        assert!(lossless_eligible(&crop, "jpg", OutputFormat::Jpeg, false));
        assert!(!lossless_eligible(&crop, "jpg", OutputFormat::Jpeg, true));
        assert!(!lossless_eligible(&Recipe { straighten: 1.0, ..crop.clone() }, "jpg", OutputFormat::Jpeg, false));
        assert!(!lossless_eligible(&Recipe { exposure: 0.1, ..crop.clone() }, "jpg", OutputFormat::Jpeg, false));
        assert!(!lossless_eligible(&crop, "png", OutputFormat::Jpeg, false));
    }

    #[test]
    fn lossless_crop_keeps_the_pixels() {
        let src = noisy_jpeg(64, 48);
        let full = decode_tj(&src);
        let crop = Rect { x: 0.3, y: 0.25, w: 0.5, h: 0.5 };
        // Crop only: the region from (16, 8), 35 × 28.
        let LosslessResult::Done { bytes, edge_moved } = transform_jpeg(&src, 1, &cropped(Recipe::default(), crop), MetadataMode::Keep).unwrap() else {
            panic!("expected Done")
        };
        assert_eq!(edge_moved, 4);
        let want = imageops::crop_imm(&full, 16, 8, 35, 28).to_image();
        assert!(max_diff(&decode_tj(&bytes), &want) <= 2);
        assert!(bytes.len() < src.len(), "smaller than the whole picture");
        // Rotated: the crop is taken from what the editor shows (48 × 64).
        let LosslessResult::Done { bytes, .. } = transform_jpeg(&src, 1, &cropped(recipe(90, false, false), crop), MetadataMode::Keep).unwrap() else {
            panic!("expected Done")
        };
        // 48 × 64: x0 = round(14.4) = 14 → 8; y0 = 16; 24 × 32 → 30 × 32.
        let want = imageops::crop_imm(&imageops::rotate90(&full), 8, 16, 30, 32).to_image();
        assert!(max_diff(&decode_tj(&bytes), &want) <= 2);
    }

    #[test]
    fn lossless_matches_decoded_rotation() {
        let src = noisy_jpeg(64, 48);
        let LosslessResult::Done { bytes: out, .. } = transform_jpeg(&src, 1, &recipe(90, false, false), MetadataMode::Keep).unwrap() else {
            panic!("expected Done")
        };
        let want = imageops::rotate90(&decode_tj(&src));
        let got = decode_tj(&out);
        assert_eq!(got.dimensions(), (48, 64));
        assert!(max_diff(&got, &want) <= 2, "max diff {}", max_diff(&got, &want));
        // Not re-encoded: same size within 1 %.
        let (a, b) = (src.len() as f64, out.len() as f64);
        assert!((a - b).abs() / a < 0.01, "source {a} bytes, output {b} bytes");
    }

    #[test]
    fn orient6_lossless_is_upright() {
        // The fixture is probably 4:2:0, where decoders differ more under transposition, so
        // re-encode its stored pixels as 4:4:4 (still four flat quadrants) and keep its EXIF.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit/orient6.jpg");
        let fixture = std::fs::read(path).unwrap();
        let stored = decode(&fixture);
        let rgb: Vec<u8> = stored.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let plain = compress_444(&rgb, stored.width(), stored.height());
        let mut jpeg = Jpeg::from_bytes(Bytes::from(plain)).unwrap();
        jpeg.set_exif(exif_of(&fixture).map(Bytes::from));
        let src = jpeg.encoder().bytes().to_vec();
        assert_eq!(orientation_of(&src), Some(6));

        let LosslessResult::Done { bytes: out, .. } = transform_jpeg(&src, 6, &recipe(0, true, false), MetadataMode::Keep).unwrap() else {
            panic!("expected Done")
        };
        assert_eq!(orientation_of(&out), Some(1));
        let upright = apply_orientation(decode(&src), 6);
        let want = imageops::flip_horizontal(&upright);
        let got = decode(&out);
        assert_eq!(got.dimensions(), (48, 64));
        assert!(max_diff(&got, &want) <= 2, "max diff {}", max_diff(&got, &want));
    }

    #[test]
    fn unaligned_reports_not_perfect() {
        let src = noisy_jpeg(65, 47);
        assert!(matches!(transform_jpeg(&src, 1, &recipe(90, false, false), MetadataMode::Keep).unwrap(), LosslessResult::NotPerfect));
    }

    #[test]
    fn eligibility() {
        let plain = Recipe::default();
        assert!(!lossless_eligible(&recipe(180, false, false), "png", OutputFormat::Jpeg, false));
        assert!(!lossless_eligible(&recipe(180, false, false), "jpg", OutputFormat::Png, false));
        assert!(lossless_eligible(&recipe(180, false, false), "JFIF", OutputFormat::Jpeg, false));
        let crop = Recipe { crop: super::super::recipe::Rect { x: 0.1, y: 0.1, w: 0.5, h: 0.5 }, ..plain };
        // Crops are lossless too now (left and top edges on the block grid).
        assert!(lossless_eligible(&crop, "jpg", OutputFormat::Jpeg, false));
        assert!(lossless_eligible(&recipe(180, false, false), "jpg", OutputFormat::Jpeg, false));
        assert!(lossless_eligible(&recipe(180, false, false), "JPEG", OutputFormat::Jpeg, false));
        assert!(!lossless_eligible(&recipe(180, false, false), "jpg", OutputFormat::Jpeg, true));
    }
}
