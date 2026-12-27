//! What the viewer's info panel (I) shows about a photo: size, format, colour profile, date taken,
//! camera, lens, exposure (with mode, metering, white balance and compensation), place, credits,
//! and every EXIF tag for "All details", read from the file's headers.

use std::io::BufReader;
use std::path::Path;

use exif::{In, Tag, Value};
use serde::Serialize;

use crate::error::MediaError;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoInfo {
    /// As displayed (EXIF rotation applied).
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bytes: u64,
    /// "2026:07:14 18:22:05" as the camera wrote it.
    pub taken: Option<String>,
    /// "Canon EOS R6" (the make is left out when the model already names it).
    pub camera: Option<String>,
    pub lens: Option<String>,
    /// mm, and the 35 mm equivalent when the camera recorded it.
    pub focal_mm: Option<f64>,
    pub focal_35mm: Option<u32>,
    pub aperture: Option<f64>,
    /// Seconds.
    pub exposure: Option<f64>,
    pub iso: Option<u32>,
    pub flash: Option<bool>,
    /// Decimal degrees.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub altitude_m: Option<f64>,
    pub software: Option<String>,
    /// What the content is ("JPEG", "HEIC", "Camera RAW", ...).
    pub format: Option<String>,
    /// The ICC profile's name when there is one ("Display P3", "Adobe RGB (1998)").
    pub color_profile: Option<String>,
    /// Exposure compensation in EV.
    pub exposure_bias: Option<f64>,
    /// "Aperture priority", "Manual", ...
    pub exposure_program: Option<String>,
    /// "Pattern", "Centre-weighted", "Spot", ...
    pub metering: Option<String>,
    /// "Auto" or "Manual".
    pub white_balance: Option<String>,
    pub artist: Option<String>,
    pub copyright: Option<String>,
    pub description: Option<String>,
    /// Every EXIF tag of the image (not of its embedded thumbnail), as the camera wrote it.
    pub details: Vec<Detail>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Detail {
    pub label: String,
    pub value: String,
}

/// Longest value listed under "All details" (maker blobs and long arrays are cut).
const DETAIL_MAX_CHARS: usize = 160;
/// Tags listed at most.
const DETAILS_MAX: usize = 300;

fn text(exif: &exif::Exif, tag: Tag) -> Option<String> {
    let f = exif.get_field(tag, In::PRIMARY)?;
    let s = match &f.value {
        Value::Ascii(parts) => parts.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>().join(" "),
        _ => f.display_value().to_string(),
    };
    let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
    (!s.is_empty()).then_some(s)
}

fn number(exif: &exif::Exif, tag: Tag) -> Option<f64> {
    let f = exif.get_field(tag, In::PRIMARY)?;
    match &f.value {
        Value::Rational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.num as f64 / r.denom as f64),
        Value::SRational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.num as f64 / r.denom as f64),
        _ => f.value.get_uint(0).map(|u| u as f64),
    }
}

/// Degrees from the three rationals (degrees, minutes, seconds) and the hemisphere letter.
fn coordinate(exif: &exif::Exif, value: Tag, reference: Tag) -> Option<f64> {
    let f = exif.get_field(value, In::PRIMARY)?;
    let Value::Rational(parts) = &f.value else { return None };
    if parts.len() < 3 || parts.iter().any(|r| r.denom == 0) {
        return None;
    }
    let deg = parts[0].to_f64() + parts[1].to_f64() / 60.0 + parts[2].to_f64() / 3600.0;
    let negative = text(exif, reference).is_some_and(|r| r.starts_with('S') || r.starts_with('W'));
    Some(if negative { -deg } else { deg })
}

fn code(exif: &exif::Exif, tag: Tag) -> Option<u32> {
    exif.get_field(tag, In::PRIMARY)?.value.get_uint(0)
}

fn exposure_program(code: u32) -> Option<&'static str> {
    Some(match code {
        1 => "Manual",
        2 => "Program",
        3 => "Aperture priority",
        4 => "Shutter priority",
        5 => "Creative",
        6 => "Action",
        7 => "Portrait",
        8 => "Landscape",
        _ => return None,
    })
}

fn metering(code: u32) -> Option<&'static str> {
    Some(match code {
        1 => "Average",
        2 => "Centre-weighted",
        3 => "Spot",
        4 => "Multi-spot",
        5 => "Pattern",
        6 => "Partial",
        _ => return None,
    })
}

/// "24–70 mm f/2.8", "18–55 mm f/3.5–5.6", "50 mm f/1.8" from LensSpecification.
fn lens_spec(exif: &exif::Exif) -> Option<String> {
    let f = exif.get_field(Tag::LensSpecification, In::PRIMARY)?;
    let Value::Rational(r) = &f.value else { return None };
    if r.len() < 4 || r[0].denom == 0 || r[1].denom == 0 {
        return None;
    }
    let n = |v: f64| format!("{}", (v * 10.0).round() / 10.0);
    let (lo, hi) = (r[0].to_f64(), r[1].to_f64());
    if lo <= 0.0 {
        return None;
    }
    let focal = if (hi - lo).abs() < 0.05 || hi <= 0.0 { format!("{} mm", n(lo)) } else { format!("{}–{} mm", n(lo), n(hi)) };
    let f_at = |x: &exif::Rational| (x.denom != 0 && x.num != 0).then(|| x.to_f64());
    let aperture = match (f_at(&r[2]), f_at(&r[3])) {
        (Some(a), Some(b)) if (a - b).abs() >= 0.05 => format!(" f/{}–{}", n(a), n(b)),
        (Some(a), _) | (None, Some(a)) => format!(" f/{}", n(a)),
        _ => String::new(),
    };
    Some(format!("{focal}{aperture}"))
}

/// "ExposureBiasValue" as "Exposure bias value".
fn words(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        let prev_lower = i > 0 && chars[i - 1].is_lowercase();
        if i > 0 && c.is_uppercase() && (prev_lower || next_lower) {
            out.push(' ');
            if next_lower {
                out.extend(c.to_lowercase());
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Every field of the image's own IFDs, worded for people.
fn details(exif: &exif::Exif) -> Vec<Detail> {
    let mut out = Vec::new();
    for f in exif.fields() {
        if f.ifd_num != In::PRIMARY || out.len() >= DETAILS_MAX {
            continue;
        }
        // Maker notes and other opaque blobs say nothing readable.
        if matches!(f.tag, Tag::MakerNote) || matches!(&f.value, Value::Undefined(b, _) if b.len() > 64) {
            continue;
        }
        let value = f.display_value().with_unit(exif).to_string();
        let value = value.trim_matches(|c: char| c == '"' || c == '\0' || c.is_whitespace()).to_string();
        if value.is_empty() {
            continue;
        }
        let value = if value.chars().count() > DETAIL_MAX_CHARS {
            format!("{}…", value.chars().take(DETAIL_MAX_CHARS).collect::<String>())
        } else {
            value
        };
        out.push(Detail { label: words(&f.tag.to_string()), value });
    }
    out
}

fn format_name(format: &str) -> &'static str {
    match format {
        "jpg" => "JPEG",
        "png" => "PNG",
        "webp" => "WebP",
        "gif" => "GIF",
        "bmp" => "BMP",
        "avif" => "AVIF",
        "heic" => "HEIC",
        "jxl" => "JPEG XL",
        "tif" => "TIFF",
        "ico" => "Icon",
        "dds" => "DDS",
        "raw" => "Camera RAW",
        "svg" => "SVG",
        "psd" => "Photoshop",
        _ => "Image",
    }
}

fn camera(make: Option<String>, model: Option<String>) -> Option<String> {
    match (make, model) {
        (Some(make), Some(model)) => {
            // "NIKON CORPORATION" + "NIKON Z 6": the model already says it.
            let brand = make.split_whitespace().next().unwrap_or("").to_lowercase();
            if model.to_lowercase().starts_with(&brand) {
                Some(model)
            } else {
                Some(format!("{make} {model}"))
            }
        }
        (make, model) => model.or(make),
    }
}

/// Reads what the file says. A file without EXIF still gets its size and dimensions.
pub fn photo_info(path: &Path) -> Result<PhotoInfo, MediaError> {
    let md = std::fs::metadata(path)?;
    let mut info = PhotoInfo { bytes: md.len(), ..Default::default() };
    let file = std::fs::File::open(path)?;
    match exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
        Ok(exif) => {
            info.taken = text(&exif, Tag::DateTimeOriginal).or_else(|| text(&exif, Tag::DateTime));
            info.camera = camera(text(&exif, Tag::Make), text(&exif, Tag::Model));
            info.lens = text(&exif, Tag::LensModel).or_else(|| {
                let spec = lens_spec(&exif)?;
                Some(match text(&exif, Tag::LensMake) {
                    Some(make) => format!("{make} {spec}"),
                    None => spec,
                })
            });
            info.focal_mm = number(&exif, Tag::FocalLength);
            info.focal_35mm = number(&exif, Tag::FocalLengthIn35mmFilm).map(|v| v as u32).filter(|v| *v > 0);
            info.aperture = number(&exif, Tag::FNumber);
            info.exposure = number(&exif, Tag::ExposureTime);
            info.iso = number(&exif, Tag::PhotographicSensitivity).map(|v| v as u32);
            info.flash = exif.get_field(Tag::Flash, In::PRIMARY).and_then(|f| f.value.get_uint(0)).map(|v| v & 1 == 1);
            let below_sea = exif.get_field(Tag::GPSAltitudeRef, In::PRIMARY).and_then(|f| f.value.get_uint(0)) == Some(1);
            (info.latitude, info.longitude, info.altitude_m) = place(
                coordinate(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef),
                coordinate(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef),
                number(&exif, Tag::GPSAltitude),
                below_sea,
            );
            info.software = text(&exif, Tag::Software);
            info.exposure_bias = number(&exif, Tag::ExposureBiasValue).filter(|v| v.is_finite());
            info.exposure_program = code(&exif, Tag::ExposureProgram).and_then(exposure_program).map(str::to_string);
            info.metering = code(&exif, Tag::MeteringMode).and_then(metering).map(str::to_string);
            info.white_balance = code(&exif, Tag::WhiteBalance).and_then(|c| match c {
                0 => Some("Auto".to_string()),
                1 => Some("Manual".to_string()),
                _ => None,
            });
            info.artist = text(&exif, Tag::Artist);
            info.copyright = text(&exif, Tag::Copyright);
            info.description = text(&exif, Tag::ImageDescription);
            info.details = details(&exif);
        }
        Err(exif::Error::NotFound(_)) => {}
        Err(e) => eprintln!("lumen: could not read EXIF of {}: {e}", path.display()),
    }
    // The size the viewer shows: the content's format decides, and EXIF orientation is applied only
    // where the decoder applies it (a portrait iPhone HEIC is already upright).
    match crate::image_header::image_header(path, 0) {
        Ok(h) => {
            info.width = Some(h.width);
            info.height = Some(h.height);
            info.format = Some(format_name(&h.format).to_string());
        }
        Err(e) => eprintln!("lumen: could not read the size of {}: {e}", path.display()),
    }
    info.color_profile = crate::icc::profile_name(path);
    Ok(info)
}

/// Where and when a photo was taken.
#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    /// Decimal degrees.
    pub latitude: f64,
    pub longitude: f64,
    /// "2026:07:14 18:22:05" as the camera wrote it.
    pub taken: Option<String>,
}

/// Where the photo at `path` was taken; `None` when it does not say, or says something impossible.
pub fn location(path: &Path) -> Result<Option<Location>, MediaError> {
    let exif = match exif::Reader::new().read_from_container(&mut BufReader::new(std::fs::File::open(path)?)) {
        Ok(exif) => exif,
        // No EXIF, or none that can be read: a photo without a place, like most.
        Err(exif::Error::Io(e)) if e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(e.into()),
        Err(_) => return Ok(None),
    };
    let (lat, lon, _) = place(
        coordinate(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef),
        coordinate(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef),
        None,
        false,
    );
    Ok(match (lat, lon) {
        (Some(latitude), Some(longitude)) if latitude.abs() <= 90.0 && longitude.abs() <= 180.0 => {
            Some(Location { latitude, longitude, taken: text(&exif, Tag::DateTimeOriginal).or_else(|| text(&exif, Tag::DateTime)) })
        }
        _ => None,
    })
}

/// Latitude, longitude and altitude as shown. GPSAltitudeRef 1 means below sea level; a 0, 0 fix
/// is what some phones write without a satellite lock, so it is no place.
fn place(lat: Option<f64>, lon: Option<f64>, alt: Option<f64>, below_sea: bool) -> (Option<f64>, Option<f64>, Option<f64>) {
    let alt = alt.filter(|a| a.is_finite()).map(|a| if below_sea { -a.abs() } else { a });
    match (lat, lon) {
        (Some(la), Some(lo)) if la == 0.0 && lo == 0.0 => (None, None, None),
        (Some(la), Some(lo)) => (Some(la), Some(lo), alt),
        _ => (None, None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_name_is_not_repeated() {
        assert_eq!(camera(Some("NIKON CORPORATION".into()), Some("NIKON Z 6".into())).as_deref(), Some("NIKON Z 6"));
        assert_eq!(camera(Some("Canon".into()), Some("EOS R6".into())).as_deref(), Some("Canon EOS R6"));
        assert_eq!(camera(None, Some("Pixel 8".into())).as_deref(), Some("Pixel 8"));
        assert_eq!(camera(None, None), None);
    }

    #[test]
    fn place_handles_depth_and_empty_fixes() {
        assert_eq!(place(Some(31.5), Some(35.5), Some(12.0), true), (Some(31.5), Some(35.5), Some(-12.0)));
        assert_eq!(place(Some(31.5), Some(35.5), Some(12.0), false), (Some(31.5), Some(35.5), Some(12.0)));
        assert_eq!(place(Some(0.0), Some(0.0), Some(5.0), false), (None, None, None));
        assert_eq!(place(Some(0.0), Some(10.0), None, false), (Some(0.0), Some(10.0), None));
        assert_eq!(place(None, Some(10.0), Some(1.0), false), (None, None, None));
    }

    #[test]
    fn location_reads_the_place_and_refuses_impossible_ones() {
        let dir = tempfile::tempdir().unwrap();
        let field = |tag, value| exif::Field { tag, ifd_num: In::PRIMARY, value };
        let dms = |d, m, s| Value::Rational(vec![exif::Rational { num: d, denom: 1 }, exif::Rational { num: m, denom: 1 }, exif::Rational { num: s, denom: 1 }]);
        let photo = |name: &str, lat: Value, ns: &[u8]| {
            let p = dir.path().join(name);
            let fields = [
                field(Tag::DateTime, Value::Ascii(vec![b"2026:07:14 18:22:05".to_vec()])),
                field(Tag::GPSLatitude, lat),
                field(Tag::GPSLatitudeRef, Value::Ascii(vec![ns.to_vec()])),
                field(Tag::GPSLongitude, dms(12, 34, 0)),
                field(Tag::GPSLongitudeRef, Value::Ascii(vec![b"E".to_vec()])),
            ];
            jpeg_with_exif(&p, &fields);
            p
        };
        let l = location(&photo("a.jpg", dms(55, 30, 36), b"S")).unwrap().unwrap();
        assert!((l.latitude + 55.51).abs() < 1e-9 && (l.longitude - 12.0 - 34.0 / 60.0).abs() < 1e-9, "{l:?}");
        assert_eq!(l.taken.as_deref(), Some("2026:07:14 18:22:05"));
        assert_eq!(location(&photo("b.jpg", dms(95, 0, 0), b"N")).unwrap(), None);
        let plain = dir.path().join("c.png");
        image::RgbImage::new(2, 2).save(&plain).unwrap();
        assert_eq!(location(&plain).unwrap(), None);
        assert!(location(&dir.path().join("gone.jpg")).is_err());
    }

    #[test]
    fn size_follows_the_content_and_orientation_rules() {
        let dir = tempfile::tempdir().unwrap();
        // An AVIF named .jpeg still gets its size.
        let p = dir.path().join("c.jpeg");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.avif"), &p).unwrap();
        let i = photo_info(&p).unwrap();
        assert_eq!((i.width, i.height), (Some(640), Some(480)));
        assert_eq!(crate::edit::export::header_size(&p), Some((640, 480)));
        let webp_as_png = dir.path().join("w.png");
        image::RgbaImage::new(12, 8).save_with_format(&webp_as_png, image::ImageFormat::WebP).unwrap();
        assert_eq!(crate::edit::export::header_size(&webp_as_png), Some((12, 8)));
        // A JPEG with orientation 6 is listed upright.
        let o = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit/orient6.jpg");
        let i = photo_info(&o).unwrap();
        let (w, h) = crate::edit::export::header_size(&o).unwrap();
        assert_eq!((i.width, i.height), (Some(h), Some(w)));
    }

    /// A JPEG with an EXIF block holding `fields` (in the image's own IFDs).
    fn jpeg_with_exif(path: &Path, fields: &[exif::Field]) {
        let mut w = exif::experimental::Writer::new();
        for f in fields {
            w.push_field(f);
        }
        let mut tiff = std::io::Cursor::new(Vec::new());
        w.write(&mut tiff, false).unwrap();
        let tiff = tiff.into_inner();
        let jpeg = crate::decode::encode_jpeg(&image::RgbaImage::from_pixel(8, 6, image::Rgba([9, 9, 9, 255])), 90, [0, 0, 0]);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&jpeg[2..]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn shooting_details_credits_and_all_tags() {
        use exif::{Field, Rational, SRational};
        let f = |tag, value| Field { tag, ifd_num: In::PRIMARY, value };
        let ascii = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
        let fields = [
            f(Tag::Make, ascii("Canon")),
            f(Tag::Model, ascii("EOS R6")),
            f(Tag::Artist, ascii("Ana Silva")),
            f(Tag::Copyright, ascii("2026 Ana Silva")),
            f(Tag::ImageDescription, ascii("Harbour at dusk")),
            f(Tag::ExposureProgram, Value::Short(vec![3])),
            f(Tag::MeteringMode, Value::Short(vec![5])),
            f(Tag::WhiteBalance, Value::Short(vec![0])),
            f(Tag::ExposureBiasValue, Value::SRational(vec![SRational { num: -2, denom: 3 }])),
            f(Tag::LensMake, ascii("Sigma")),
            f(
                Tag::LensSpecification,
                Value::Rational(vec![
                    Rational { num: 24, denom: 1 },
                    Rational { num: 70, denom: 1 },
                    Rational { num: 28, denom: 10 },
                    Rational { num: 28, denom: 10 },
                ]),
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        jpeg_with_exif(&p, &fields);
        let i = photo_info(&p).unwrap();
        assert_eq!(i.camera.as_deref(), Some("Canon EOS R6"));
        assert_eq!(i.lens.as_deref(), Some("Sigma 24–70 mm f/2.8"));
        assert_eq!(i.exposure_program.as_deref(), Some("Aperture priority"));
        assert_eq!(i.metering.as_deref(), Some("Pattern"));
        assert_eq!(i.white_balance.as_deref(), Some("Auto"));
        assert!((i.exposure_bias.unwrap() + 0.6667).abs() < 0.001);
        assert_eq!((i.artist.as_deref(), i.copyright.as_deref()), (Some("Ana Silva"), Some("2026 Ana Silva")));
        assert_eq!(i.description.as_deref(), Some("Harbour at dusk"));
        assert_eq!(i.format.as_deref(), Some("JPEG"));
        assert!(i.details.iter().any(|d| d.label == "Exposure program" && d.value.contains("aperture")), "{:?}", i.details);
        assert!(i.details.iter().any(|d| d.label == "Model" && d.value == "EOS R6"));
    }

    #[test]
    fn words_and_lens_ranges() {
        assert_eq!(words("ExposureBiasValue"), "Exposure bias value");
        assert_eq!(words("GPSLatitude"), "GPS latitude");
        assert_eq!(words("ISOSpeed"), "ISO speed");
        assert_eq!(words("Model"), "Model");
        assert_eq!(metering(2), Some("Centre-weighted"));
        assert_eq!(exposure_program(0), None);
    }

    #[test]
    fn colour_profile_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p3.jpg");
        let jpeg = crate::decode::encode_jpeg(&image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255])), 90, [0, 0, 0]);
        std::fs::write(&p, crate::icc::embed_in_jpeg(jpeg, &crate::icc::tests::profile("Display P3", 0))).unwrap();
        assert_eq!(photo_info(&p).unwrap().color_profile.as_deref(), Some("Display P3"));
    }

    #[test]
    fn a_file_without_exif_has_size_and_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        image::RgbaImage::new(40, 30).save(&p).unwrap();
        let i = photo_info(&p).unwrap();
        assert_eq!((i.width, i.height, i.camera), (Some(40), Some(30), None));
        assert!(i.bytes > 0);
    }
}
