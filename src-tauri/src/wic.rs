//! HEIC/HEIF/AVIF decoding (and their ICC profile) through the Windows Imaging Component. No
//! Tauri dependency.

use crate::decode::check_dimensions;
use crate::error::MediaError;
use image::RgbaImage;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

const WINCODEC_ERR_COMPONENTNOTFOUND: i32 = 0x88982F50u32 as i32;
const HR_FILE_NOT_FOUND: i32 = 0x80070002u32 as i32;
const HR_PATH_NOT_FOUND: i32 = 0x80070003u32 as i32;
const HR_ACCESS_DENIED: i32 = 0x80070005u32 as i32;

/// Initialises COM (multithreaded) once per thread; uninitialises when the thread exits.
struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

thread_local! {
    static COM: ComGuard = {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // RPC_E_CHANGED_MODE: the thread is already STA; COM still works, we just don't own the init.
        ComGuard(hr.is_ok())
    };
}

/// Maps a WIC/Win32 HRESULT to a user-facing error. `ext` is the lowercase file extension.
pub(crate) fn map_wic_error(hr: i32, ext: &str) -> MediaError {
    match hr {
        WINCODEC_ERR_COMPONENTNOTFOUND => match ext {
            "heic" | "heif" => MediaError::HeifExtensionMissing,
            raw if crate::scan::is_raw(raw) => MediaError::RawExtensionMissing,
            _ => MediaError::Unsupported(ext.to_string()),
        },
        HR_FILE_NOT_FOUND | HR_PATH_NOT_FOUND => {
            MediaError::NotFound(format!("wic: HRESULT 0x{:08X}", hr as u32))
        }
        HR_ACCESS_DENIED => MediaError::AccessDenied(format!("wic: HRESULT 0x{:08X}", hr as u32)),
        _ => MediaError::Decode(format!("wic: HRESULT 0x{:08X}", hr as u32)),
    }
}

/// Which frame of a multi-frame file: a TIFF page, or the largest image of an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Index(u32),
    Largest,
}

/// A frame's header facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub alpha: bool,
    /// Frames in the file (TIFF pages, icon sizes).
    pub frames: u32,
}

/// Decodes the first frame at full size to RGBA.
///
/// Orientation rule: the frame is returned exactly as WIC decodes it and no EXIF orientation is
/// read or applied here. For HEIF/AVIF, rotation and mirroring live in the container's irot/imir
/// transform properties, which the codec applies itself; EXIF orientation is informational in the
/// HEIF spec (libheif ignores it by default). Applying it again would double-rotate.
pub fn decode(path: &Path) -> Result<RgbaImage, MediaError> {
    decode_scaled(path, u32::MAX)
}

/// Like [`decode`], but a frame whose long edge is more than twice `target` is scaled by WIC
/// (Fant) to twice `target` while it is read, so only the small buffer is allocated. The caller
/// resizes the rest of the way with its own (better) filter.
pub fn decode_scaled(path: &Path, target: u32) -> Result<RgbaImage, MediaError> {
    decode_pick(path, Pick::Index(0), target)
}

/// [`decode_scaled`] of the chosen frame.
pub fn decode_pick(path: &Path, pick: Pick, target: u32) -> Result<RgbaImage, MediaError> {
    let ext = kind_of(path);
    let (factory, decoder) = open_decoder(path, &ext)?;
    let frame = choose(&decoder, pick, &ext)?;
    decode_inner(&factory, &frame, &ext, target)
}

/// Size, alpha and frame count of the chosen frame, from the headers only.
pub fn frame_info(path: &Path, pick: Pick) -> Result<FrameInfo, MediaError> {
    let ext = kind_of(path);
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, &ext);
    let (_, decoder) = open_decoder(path, &ext)?;
    let frames = unsafe { decoder.GetFrameCount() }.map_err(wic)?;
    let frame = choose(&decoder, pick, &ext)?;
    let (mut width, mut height) = (0u32, 0u32);
    unsafe { frame.GetSize(&mut width, &mut height) }.map_err(wic)?;
    let format = unsafe { frame.GetPixelFormat() }.map_err(wic)?;
    Ok(FrameInfo { width, height, alpha: format_has_alpha(&format), frames })
}

fn choose(decoder: &IWICBitmapDecoder, pick: Pick, ext: &str) -> Result<IWICBitmapFrameDecode, MediaError> {
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, ext);
    unsafe {
        let count = decoder.GetFrameCount().map_err(wic)?;
        let index = match pick {
            Pick::Index(i) if i < count => i,
            Pick::Index(i) => return Err(MediaError::NotFound(format!("page {} of {count}", i + 1))),
            Pick::Largest => {
                let mut best = (0u32, 0u64);
                for i in 0..count {
                    let f = decoder.GetFrame(i).map_err(wic)?;
                    let (mut w, mut h) = (0u32, 0u32);
                    f.GetSize(&mut w, &mut h).map_err(wic)?;
                    if w as u64 * h as u64 > best.1 {
                        best = (i, w as u64 * h as u64);
                    }
                }
                best.0
            }
        };
        decoder.GetFrame(index).map_err(wic)
    }
}

/// Size of the first frame from the container header, without decoding pixels.
pub fn dimensions(path: &Path) -> Result<(u32, u32), MediaError> {
    let ext = kind_of(path);
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, &ext);
    let (_, frame) = open_frame(path, &ext)?;
    let (mut w, mut h) = (0u32, 0u32);
    unsafe { frame.GetSize(&mut w, &mut h) }.map_err(wic)?;
    Ok((w, h))
}

/// Largest embedded ICC profile accepted (real ones are a few KB to a few MB).
const MAX_ICC_BYTES: u32 = 64 * 1024 * 1024;

/// The first frame's ICC profile, if it has one. A color context that only names an EXIF color
/// space (no profile bytes) counts as none.
pub fn icc_profile(path: &Path) -> Result<Option<Vec<u8>>, MediaError> {
    let ext = kind_of(path);
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, &ext);
    let (factory, frame) = open_frame(path, &ext)?;
    unsafe {
        let mut count = 0u32;
        // Count query: a null array (the safe wrapper always passes a pointer).
        (Interface::vtable(&frame).GetColorContexts)(Interface::as_raw(&frame), 0, std::ptr::null_mut(), &mut count)
            .ok()
            .map_err(wic)?;
        if count == 0 {
            return Ok(None);
        }
        // WIC fills contexts the caller created.
        let mut contexts: Vec<Option<IWICColorContext>> =
            (0..count).map(|_| factory.CreateColorContext().map(Some)).collect::<Result<_, _>>().map_err(wic)?;
        let mut got = 0u32;
        frame.GetColorContexts(&mut contexts, &mut got).map_err(wic)?;
        for ctx in contexts.iter().take(got as usize).flatten() {
            if ctx.GetType().map_err(wic)? != WICColorContextProfile {
                continue;
            }
            let mut len = 0u32;
            (Interface::vtable(ctx).GetProfileBytes)(Interface::as_raw(ctx), 0, std::ptr::null_mut(), &mut len)
                .ok()
                .map_err(wic)?;
            if len == 0 {
                continue;
            }
            if len > MAX_ICC_BYTES {
                eprintln!("lumen: ICC profile of {} is {len} bytes; ignored", path.display());
                continue;
            }
            let mut buf = vec![0u8; len as usize];
            let mut actual = 0u32;
            ctx.GetProfileBytes(&mut buf, &mut actual).map_err(wic)?;
            buf.truncate(actual as usize);
            return Ok(Some(buf));
        }
        Ok(None)
    }
}

fn format_has_alpha(format: &windows::core::GUID) -> bool {
    [
        GUID_WICPixelFormat32bppBGRA,
        GUID_WICPixelFormat32bppRGBA,
        GUID_WICPixelFormat32bppPBGRA,
        GUID_WICPixelFormat32bppPRGBA,
        GUID_WICPixelFormat64bppRGBA,
        GUID_WICPixelFormat64bppBGRA,
        GUID_WICPixelFormat64bppPRGBA,
        GUID_WICPixelFormat64bppPBGRA,
        GUID_WICPixelFormat64bppRGBAHalf,
        GUID_WICPixelFormat64bppPRGBAHalf,
        GUID_WICPixelFormat128bppRGBAFloat,
        GUID_WICPixelFormat128bppPRGBAFloat,
    ]
    .contains(format)
}

/// What the file is, for error messages: its content first (a HEIC named .jpg still asks for the
/// HEIF extension), then its name.
fn kind_of(path: &Path) -> String {
    match crate::decode::sniffed_ext(path) {
        Some(k) => k.to_string(),
        None => path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default(),
    }
}

/// Size of a `w` x `h` frame scaled so its long edge is at most `2 * target` (unchanged when it
/// already is, or when `target` is unbounded).
pub(crate) fn scaled_size(w: u32, h: u32, target: u32) -> (u32, u32) {
    let limit = target.saturating_mul(2);
    let long = w.max(h);
    if target == u32::MAX || long <= limit || long == 0 {
        return (w, h);
    }
    let s = limit as f64 / long as f64;
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

/// Makes sure COM is initialised on the calling thread (see `COM`).
pub(crate) fn ensure_com() {
    COM.with(|_| ());
}

fn open_frame(path: &Path, ext: &str) -> Result<(IWICImagingFactory, IWICBitmapFrameDecode), MediaError> {
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, ext);
    let (factory, decoder) = open_decoder(path, ext)?;
    let frame = unsafe { decoder.GetFrame(0) }.map_err(wic)?;
    Ok((factory, frame))
}

fn open_decoder(path: &Path, ext: &str) -> Result<(IWICImagingFactory, IWICBitmapDecoder), MediaError> {
    ensure_com();
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, ext);
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(wic)?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(wic)?;
        Ok((factory, decoder))
    }
}

fn decode_inner(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode, ext: &str, target: u32) -> Result<RgbaImage, MediaError> {
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, ext);
    unsafe {
        let (mut fw, mut fh) = (0u32, 0u32);
        frame.GetSize(&mut fw, &mut fh).map_err(wic)?;
        // Hostile-file guard: reject from the header, before any pixel buffer exists.
        check_dimensions(fw as u64, fh as u64)?;
        let (w, h) = scaled_size(fw, fh, target);
        let source: IWICBitmapSource = if (w, h) == (fw, fh) {
            frame.cast().map_err(wic)?
        } else {
            let scaler = factory.CreateBitmapScaler().map_err(wic)?;
            scaler.Initialize(frame, w, h, WICBitmapInterpolationModeFant).map_err(wic)?;
            scaler.cast().map_err(wic)?
        };
        // The codec decodes the full frame internally; one large decode at a time.
        let _one_at_a_time = crate::decode::large_decode_guard(fw as u64, fh as u64);
        let converted = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &source).map_err(wic)?;
        // Fallible allocation: an out-of-memory abort would bypass catch_unwind and kill the app.
        let len = (w as usize) * (h as usize) * 4;
        let mut buf = Vec::new();
        buf.try_reserve_exact(len)
            .map_err(|_| MediaError::Decode(format!("wic: cannot allocate {w}x{h} frame")))?;
        buf.resize(len, 0u8);
        converted.CopyPixels(std::ptr::null(), w * 4, &mut buf).map_err(wic)?;
        RgbaImage::from_raw(w, h, buf)
            .ok_or_else(|| MediaError::Decode("wic: pixel buffer size mismatch".into()))
    }
}

/// A JPEG through Windows' decoder at `eighths`/8 of its size (Windows scales by 1, 2, 4 and 8
/// eighths). It is libjpeg-turbo with its SIMD code, so the pixels are exactly those of our own
/// build without it, sooner. `None` when Windows cannot do it that way (CMYK, another scale).
pub(crate) fn decode_jpeg(bytes: &[u8], eighths: usize) -> Result<Option<RgbaImage>, MediaError> {
    ensure_com();
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, "jpg");
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(wic)?;
        let stream = factory.CreateStream().map_err(wic)?;
        // The stream reads `bytes` in place; it does not outlive this call.
        stream.InitializeFromMemory(bytes).map_err(wic)?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).map_err(wic)?;
        let frame = decoder.GetFrame(0).map_err(wic)?;
        let format = frame.GetPixelFormat().map_err(wic)?;
        let channels = match format {
            f if f == GUID_WICPixelFormat24bppBGR => 3,
            f if f == GUID_WICPixelFormat8bppGray => 1,
            _ => return Ok(None),
        };
        let (mut fw, mut fh) = (0u32, 0u32);
        frame.GetSize(&mut fw, &mut fh).map_err(wic)?;
        check_dimensions(fw as u64, fh as u64)?;
        let scaled = |v: u32| (v as u64 * eighths as u64).div_ceil(8) as u32;
        let (w, h) = (scaled(fw), scaled(fh));
        let transform: IWICBitmapSourceTransform = frame.cast().map_err(wic)?;
        let (mut cw, mut ch) = (w, h);
        transform.GetClosestSize(&mut cw, &mut ch).map_err(wic)?;
        if (cw, ch) != (w, h) {
            return Ok(None);
        }
        let _one_at_a_time = crate::decode::large_decode_guard(w as u64, h as u64);
        let stride = w * channels;
        let mut raw = vec![0u8; stride as usize * h as usize];
        transform.CopyPixels(std::ptr::null(), w, h, &format, WICBitmapTransformRotate0, stride, &mut raw).map_err(wic)?;
        let mut out = vec![255u8; w as usize * h as usize * 4];
        if channels == 3 {
            for (o, p) in out.chunks_exact_mut(4).zip(raw.chunks_exact(3)) {
                (o[0], o[1], o[2]) = (p[2], p[1], p[0]);
            }
        } else {
            for (o, &g) in out.chunks_exact_mut(4).zip(&raw) {
                (o[0], o[1], o[2]) = (g, g, g);
            }
        }
        Ok(RgbaImage::from_raw(w, h, out))
    }
}

/// The colours of `img` as a 4:2:0 JPEG by Windows' encoder: libjpeg-turbo with its SIMD code, so
/// the file is the one our own build without it makes, about three times sooner.
pub(crate) fn encode_jpeg(img: &RgbaImage, quality: u8) -> Result<Vec<u8>, MediaError> {
    use windows::core::{w, PWSTR};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, IPropertyBag2, PROPBAG2};
    use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
    ensure_com();
    let wic = |e: windows::core::Error| map_wic_error(e.code().0, "jpg");
    let (w, h) = img.dimensions();
    let mut bgr = vec![0u8; w as usize * h as usize * 3];
    for (o, p) in bgr.chunks_exact_mut(3).zip(img.as_raw().chunks_exact(4)) {
        (o[0], o[1], o[2]) = (p[2], p[1], p[0]);
    }
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(wic)?;
        let stream = CreateStreamOnHGlobal(Default::default(), true).map_err(wic)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null()).map_err(wic)?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).map_err(wic)?;
        let (mut frame, mut options) = (None, None::<IPropertyBag2>);
        encoder.CreateNewFrame(&mut frame, &mut options).map_err(wic)?;
        let frame = frame.ok_or_else(|| MediaError::Decode("wic: no frame to write".into()))?;
        if let Some(bag) = &options {
            let set = |name: windows::core::PCWSTR, value: VARIANT| {
                let prop = PROPBAG2 { pstrName: PWSTR(name.as_ptr() as *mut u16), ..Default::default() };
                bag.Write(1, &prop, &value)
            };
            set(w!("ImageQuality"), VARIANT::from(quality as f32 / 100.0)).map_err(wic)?;
            set(w!("JpegYCrCbSubsampling"), VARIANT::from(WICJpegYCrCbSubsampling420.0 as u8)).map_err(wic)?;
        }
        frame.Initialize(options.as_ref()).map_err(wic)?;
        frame.SetSize(w, h).map_err(wic)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format).map_err(wic)?;
        frame.WritePixels(h, w * 3, &bgr).map_err(wic)?;
        frame.Commit().map_err(wic)?;
        encoder.Commit().map_err(wic)?;
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).map_err(wic)?;
        let mut out = vec![0u8; stat.cbSize as usize];
        stream.Seek(0, STREAM_SEEK_SET, None).map_err(wic)?;
        let mut read = 0u32;
        stream.Read(out.as_mut_ptr().cast(), out.len() as u32, Some(&mut read)).ok().map_err(wic)?;
        out.truncate(read as usize);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
    }

    #[test]
    fn avif_decodes_via_wic() {
        let img = decode(&fixture("sample.avif")).unwrap();
        assert_eq!((img.width(), img.height()), (640, 480));
    }

    #[test]
    fn heic_decodes_via_wic_if_fixture_present() {
        let f = fixture("sample.heic");
        if !f.exists() {
            eprintln!("skipped: add sample.heic");
            return;
        }
        let img = decode(&f).unwrap();
        assert!(img.width() > 0 && img.height() > 0);
    }

    #[test]
    fn missing_codec_maps_to_heif_extension_missing() {
        let hr = 0x88982F50u32 as i32;
        assert_eq!(map_wic_error(hr, "heic"), MediaError::HeifExtensionMissing);
        assert_eq!(map_wic_error(hr, "heif"), MediaError::HeifExtensionMissing);
        assert_eq!(map_wic_error(hr, "nef"), MediaError::RawExtensionMissing);
        assert_eq!(map_wic_error(hr, "tif"), MediaError::Unsupported("tif".into()));
        assert!(matches!(map_wic_error(hr, "avif"), MediaError::Unsupported(_)));
        assert!(matches!(map_wic_error(0x80070002u32 as i32, "heic"), MediaError::NotFound(_)));
        assert!(matches!(map_wic_error(0x80070005u32 as i32, "heic"), MediaError::AccessDenied(_)));
        assert!(matches!(map_wic_error(0x88982F60u32 as i32, "heic"), MediaError::Decode(_)));
    }

    #[test]
    fn dimensions_from_header() {
        assert_eq!(dimensions(&fixture("sample.avif")).unwrap(), (640, 480));
        assert!(matches!(dimensions(&fixture("nope.avif")), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn icc_profile_reads_without_error() {
        // The fixture may or may not carry a profile; either way the call succeeds, and a profile
        // that is returned looks like one (size field and the 'acsp' signature).
        match icc_profile(&fixture("sample.avif")).unwrap() {
            Some(p) => {
                assert!(p.len() >= 128, "{} bytes", p.len());
                assert_eq!(&p[36..40], b"acsp");
            }
            None => eprintln!("sample.avif has no ICC profile"),
        }
        assert!(matches!(icc_profile(&fixture("nope.avif")), Err(MediaError::NotFound(_))));
        let heic = fixture("sample.heic");
        if heic.exists() {
            icc_profile(&heic).unwrap();
        }
    }

    #[test]
    fn scaled_decode_reads_a_smaller_frame() {
        assert_eq!(scaled_size(640, 480, u32::MAX), (640, 480));
        assert_eq!(scaled_size(640, 480, 320), (640, 480));
        assert_eq!(scaled_size(640, 480, 100), (200, 150));
        assert_eq!(scaled_size(480, 640, 100), (150, 200));
        let img = decode_scaled(&fixture("sample.avif"), 100).unwrap();
        assert_eq!((img.width(), img.height()), (200, 150));
        let img = decode_scaled(&fixture("sample.avif"), 1000).unwrap();
        assert_eq!((img.width(), img.height()), (640, 480));
    }

    #[test]
    fn tiff_pages_and_icon_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let tif = dir.path().join("scan.tif");
        std::fs::write(&tif, test_files::tiff(&[(6, 4, [200, 0, 0]), (3, 5, [0, 0, 200])], None)).unwrap();
        let first = frame_info(&tif, Pick::Index(0)).unwrap();
        assert_eq!((first.width, first.height, first.frames), (6, 4, 2));
        let page2 = decode_pick(&tif, Pick::Index(1), u32::MAX).unwrap();
        assert_eq!(page2.dimensions(), (3, 5));
        assert!(page2.get_pixel(1, 1)[2] > 150);
        assert!(matches!(decode_pick(&tif, Pick::Index(2), u32::MAX), Err(MediaError::NotFound(_))));
        let ico = dir.path().join("app.ico");
        std::fs::write(&ico, test_files::ico(&[16, 48, 32])).unwrap();
        let big = frame_info(&ico, Pick::Largest).unwrap();
        assert_eq!((big.width, big.height, big.frames, big.alpha), (48, 48, 3, true));
        assert_eq!(decode_pick(&ico, Pick::Largest, u32::MAX).unwrap().dimensions(), (48, 48));
    }

    #[test]
    fn alpha_from_the_pixel_format() {
        assert!(format_has_alpha(&GUID_WICPixelFormat32bppBGRA));
        assert!(!format_has_alpha(&GUID_WICPixelFormat24bppBGR));
        assert!(!format_has_alpha(&GUID_WICPixelFormat32bppBGR));
        let info = frame_info(&fixture("sample.avif"), Pick::Index(0)).unwrap();
        assert_eq!((info.width, info.height, info.frames), (640, 480, 1));
    }

    #[test]
    fn missing_file_is_not_found() {
        let e = decode(&fixture("nope.avif")).unwrap_err();
        assert!(matches!(e, MediaError::NotFound(_)), "{e:?}");
    }

    #[test]
    fn decodes_repeatedly_across_threads() {
        let hs: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| decode(&fixture("sample.avif")).unwrap().width()))
            .collect();
        for h in hs {
            assert_eq!(h.join().unwrap(), 640);
        }
    }
}

/// Tiny TIFF and ICO files built in memory for tests.
#[cfg(test)]
pub(crate) mod test_files {
    /// An uncompressed little-endian RGB TIFF with one page per (width, height, colour); `orientation`
    /// goes into the first page.
    pub fn tiff(pages: &[(u32, u32, [u8; 3])], orientation: Option<u16>) -> Vec<u8> {
        let mut out = b"II*\0".to_vec();
        out.extend_from_slice(&8u32.to_le_bytes());
        for (n, &(w, h, rgb)) in pages.iter().enumerate() {
            let ifd_at = out.len();
            let mut entries: Vec<(u16, u16, u32, u32)> = vec![
                (256, 4, 1, w),
                (257, 4, 1, h),
                (258, 3, 3, 0), // patched: offset of 8,8,8
                (259, 3, 1, 1),
                (262, 3, 1, 2),
                (273, 4, 1, 0), // patched: strip offset
                (277, 3, 1, 3),
                (278, 4, 1, h),
                (279, 4, 1, w * h * 3),
                (284, 3, 1, 1),
            ];
            if let (0, Some(o)) = (n, orientation) {
                entries.push((274, 3, 1, o as u32));
                entries.sort_by_key(|e| e.0);
            }
            let ifd_len = 2 + entries.len() * 12 + 4;
            let bps_at = (ifd_at + ifd_len) as u32;
            let data_at = bps_at + 6;
            let next = if n + 1 < pages.len() { data_at + w * h * 3 } else { 0 };
            out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
            for (tag, kind, count, value) in entries {
                let value = match tag {
                    258 => bps_at,
                    273 => data_at,
                    _ => value,
                };
                out.extend_from_slice(&tag.to_le_bytes());
                out.extend_from_slice(&kind.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
                if kind == 3 && count == 1 {
                    out.extend_from_slice(&(value as u16).to_le_bytes());
                    out.extend_from_slice(&[0, 0]);
                } else {
                    out.extend_from_slice(&value.to_le_bytes());
                }
            }
            out.extend_from_slice(&next.to_le_bytes());
            for _ in 0..3 {
                out.extend_from_slice(&8u16.to_le_bytes());
            }
            for _ in 0..w * h {
                out.extend_from_slice(&rgb);
            }
        }
        out
    }

    /// An icon with one PNG-compressed, half-transparent square per size.
    pub fn ico(sizes: &[u32]) -> Vec<u8> {
        let pngs: Vec<Vec<u8>> = sizes
            .iter()
            .map(|&s| {
                let mut b = Vec::new();
                image::RgbaImage::from_pixel(s, s, image::Rgba([0, 120, 200, 128]))
                    .write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png)
                    .unwrap();
                b
            })
            .collect();
        let mut out = vec![0, 0, 1, 0];
        out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * sizes.len() as u32;
        for (s, png) in sizes.iter().zip(&pngs) {
            out.extend_from_slice(&[(*s % 256) as u8, (*s % 256) as u8, 0, 0]);
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(&(png.len() as u32).to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            offset += png.len() as u32;
        }
        for png in pngs {
            out.extend_from_slice(&png);
        }
        out
    }
}
