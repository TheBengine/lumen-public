//! Minimal FFI to the libjxl 0.12 encoder (static, built by build.rs from `jpegxl-src`).
//! Struct layouts are copied from `jxl/codestream_header.h`, `jxl/color_encoding.h` and
//! `jxl/types.h`; sizes were checked with a one-off C `sizeof` (MSVC x64).

use std::ffi::c_void;
use std::os::raw::{c_char, c_int};
use std::ptr;

use image::RgbaImage;

use super::encode::EncodeMeta;
use crate::error::MediaError;

type JxlBool = c_int;
type JxlEncoderStatus = c_int;
const JXL_ENC_SUCCESS: JxlEncoderStatus = 0;
const JXL_ENC_NEED_MORE_OUTPUT: JxlEncoderStatus = 2;
const JXL_TYPE_UINT8: c_int = 2;
const JXL_NATIVE_ENDIAN: c_int = 0;

#[repr(C)]
struct JxlEncoder {
    _private: [u8; 0],
}

#[repr(C)]
struct JxlEncoderFrameSettings {
    _private: [u8; 0],
}

#[repr(C)]
struct JxlPreviewHeader {
    xsize: u32,
    ysize: u32,
}

#[repr(C)]
struct JxlAnimationHeader {
    tps_numerator: u32,
    tps_denominator: u32,
    num_loops: u32,
    have_timecodes: JxlBool,
}

#[repr(C)]
struct JxlBasicInfo {
    have_container: JxlBool,
    xsize: u32,
    ysize: u32,
    bits_per_sample: u32,
    exponent_bits_per_sample: u32,
    intensity_target: f32,
    min_nits: f32,
    relative_to_max_display: JxlBool,
    linear_below: f32,
    uses_original_profile: JxlBool,
    have_preview: JxlBool,
    have_animation: JxlBool,
    orientation: c_int,
    num_color_channels: u32,
    num_extra_channels: u32,
    alpha_bits: u32,
    alpha_exponent_bits: u32,
    alpha_premultiplied: JxlBool,
    preview: JxlPreviewHeader,
    animation: JxlAnimationHeader,
    intrinsic_xsize: u32,
    intrinsic_ysize: u32,
    padding: [u8; 100],
}

#[repr(C)]
struct JxlPixelFormat {
    num_channels: u32,
    data_type: c_int,
    endianness: c_int,
    align: usize,
}

#[repr(C)]
struct JxlColorEncoding {
    color_space: c_int,
    white_point: c_int,
    white_point_xy: [f64; 2],
    primaries: c_int,
    primaries_red_xy: [f64; 2],
    primaries_green_xy: [f64; 2],
    primaries_blue_xy: [f64; 2],
    transfer_function: c_int,
    gamma: f64,
    rendering_intent: c_int,
}

const _: () = assert!(std::mem::size_of::<JxlBasicInfo>() == 204);
const _: () = assert!(std::mem::size_of::<JxlPixelFormat>() == 24);
const _: () = assert!(std::mem::size_of::<JxlColorEncoding>() == 104);

/// `JxlParallelRetCode`: 0 is success.
type JxlParallelRetCode = c_int;
type JxlParallelRunInit = unsafe extern "C" fn(jpegxl_opaque: *mut c_void, num_threads: usize) -> JxlParallelRetCode;
type JxlParallelRunFunction = unsafe extern "C" fn(jpegxl_opaque: *mut c_void, value: u32, thread_id: usize);
type JxlParallelRunner = unsafe extern "C" fn(
    runner_opaque: *mut c_void,
    jpegxl_opaque: *mut c_void,
    init: Option<JxlParallelRunInit>,
    func: Option<JxlParallelRunFunction>,
    start_range: u32,
    end_range: u32,
) -> JxlParallelRetCode;
const JXL_PARALLEL_RET_RUNNER_ERROR: JxlParallelRetCode = -1;

extern "C" {
    fn JxlEncoderSetParallelRunner(enc: *mut JxlEncoder, runner: JxlParallelRunner, runner_opaque: *mut c_void) -> JxlEncoderStatus;
    fn JxlEncoderCreate(memory_manager: *const c_void) -> *mut JxlEncoder;
    fn JxlEncoderDestroy(enc: *mut JxlEncoder);
    fn JxlEncoderGetError(enc: *mut JxlEncoder) -> c_int;
    fn JxlEncoderInitBasicInfo(info: *mut JxlBasicInfo);
    fn JxlEncoderSetBasicInfo(enc: *mut JxlEncoder, info: *const JxlBasicInfo) -> JxlEncoderStatus;
    fn JxlColorEncodingSetToSRGB(color_encoding: *mut JxlColorEncoding, is_gray: JxlBool);
    fn JxlEncoderSetColorEncoding(enc: *mut JxlEncoder, color: *const JxlColorEncoding) -> JxlEncoderStatus;
    fn JxlEncoderSetICCProfile(enc: *mut JxlEncoder, icc_profile: *const u8, size: usize) -> JxlEncoderStatus;
    fn JxlEncoderFrameSettingsCreate(
        enc: *mut JxlEncoder,
        source: *const JxlEncoderFrameSettings,
    ) -> *mut JxlEncoderFrameSettings;
    fn JxlEncoderSetFrameDistance(frame_settings: *mut JxlEncoderFrameSettings, distance: f32) -> JxlEncoderStatus;
    fn JxlEncoderUseBoxes(enc: *mut JxlEncoder) -> JxlEncoderStatus;
    fn JxlEncoderAddBox(
        enc: *mut JxlEncoder,
        box_type: *const c_char,
        contents: *const u8,
        size: usize,
        compress_box: JxlBool,
    ) -> JxlEncoderStatus;
    fn JxlEncoderCloseBoxes(enc: *mut JxlEncoder);
    fn JxlEncoderAddImageFrame(
        frame_settings: *const JxlEncoderFrameSettings,
        pixel_format: *const JxlPixelFormat,
        buffer: *const c_void,
        size: usize,
    ) -> JxlEncoderStatus;
    fn JxlEncoderCloseInput(enc: *mut JxlEncoder);
    fn JxlEncoderProcessOutput(enc: *mut JxlEncoder, next_out: *mut *mut u8, avail_out: *mut usize) -> JxlEncoderStatus;
}

/// libjxl's opaque pointer, shared by the runner's worker threads (libjxl's contract: `func` may
/// be called concurrently from as many threads as `init` was told).
#[derive(Clone, Copy)]
struct Opaque(*mut c_void);
// SAFETY: libjxl requires the runner to call `func` from several threads at once; it is written
// for exactly that.
unsafe impl Send for Opaque {}
unsafe impl Sync for Opaque {}

/// A `JxlParallelRunner` on scoped std threads: `init(n)`, then `func(i, thread)` for every `i` in
/// `start..end`, taken from a shared counter by `n` = min(threads, items) workers. `runner_opaque`
/// points to the thread count (a `usize`). The caller's thread is one of the workers, and if the
/// OS refuses a thread the remaining work is done by the threads that did start.
unsafe extern "C" fn run_parallel(
    runner_opaque: *mut c_void,
    jpegxl_opaque: *mut c_void,
    init: Option<JxlParallelRunInit>,
    func: Option<JxlParallelRunFunction>,
    start: u32,
    end: u32,
) -> JxlParallelRetCode {
    let (Some(init), Some(func)) = (init, func) else { return JXL_PARALLEL_RET_RUNNER_ERROR };
    if end < start {
        return JXL_PARALLEL_RET_RUNNER_ERROR;
    }
    // SAFETY: runner_opaque is the `usize` that encode_rgba keeps alive for the encoder's lifetime.
    let threads = unsafe { *(runner_opaque as *const usize) }.max(1);
    let n = threads.min((end - start) as usize).max(1);
    // SAFETY: called as libjxl's contract asks, before any `func`.
    let ret = unsafe { init(jpegxl_opaque, n) };
    if ret != 0 {
        return ret;
    }
    let next = std::sync::atomic::AtomicU32::new(start);
    let opaque = Opaque(jpegxl_opaque);
    let work = |thread_id: usize| {
        let o = opaque;
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= end {
                break;
            }
            // SAFETY: i is in start..end and thread_id < n, as `init` was told.
            unsafe { func(o.0, i, thread_id) };
        }
    };
    if n == 1 {
        work(0);
        return 0;
    }
    std::thread::scope(|s| {
        for id in 1..n {
            if let Err(e) = std::thread::Builder::new().spawn_scoped(s, move || work(id)) {
                eprintln!("lumen: JXL encoder thread not started ({e}); fewer threads do the work");
                break;
            }
        }
        work(0);
    });
    0
}

/// Owns a `JxlEncoder` and destroys it on drop.
struct Encoder(*mut JxlEncoder);

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: self.0 came from JxlEncoderCreate and is destroyed exactly once.
        unsafe { JxlEncoderDestroy(self.0) }
    }
}

impl Encoder {
    fn check(&self, status: JxlEncoderStatus, step: &str) -> Result<(), MediaError> {
        if status == JXL_ENC_SUCCESS {
            return Ok(());
        }
        // SAFETY: self.0 is a live encoder.
        let code = unsafe { JxlEncoderGetError(self.0) };
        Err(MediaError::Io(format!("encode JXL: {step} failed (libjxl error {code})")))
    }
}

/// Encodes 8-bit sRGB pixels as JXL at Butteraugli `distance`. An alpha channel is written only
/// when some pixel is not fully opaque. `meta.icc` replaces the sRGB tag; `meta.exif` (raw TIFF
/// bytes) goes into an `Exif` box.
pub fn encode_rgba(img: &RgbaImage, distance: f32, meta: &EncodeMeta) -> Result<Vec<u8>, MediaError> {
    let (w, h) = img.dimensions();
    let has_alpha = img.pixels().any(|p| p[3] < 255);
    let rgb;
    let pixels: &[u8] = if has_alpha {
        img.as_raw()
    } else {
        rgb = img.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect::<Vec<u8>>();
        &rgb
    };
    let channels = if has_alpha { 4 } else { 3 };

    // SAFETY: every pointer passed below is valid for the duration of its call: the encoder
    // handle is live until `enc` drops, and all buffers outlive the calls that read them
    // (libjxl copies frame pixels, boxes and ICC data before returning).
    unsafe {
        let raw = JxlEncoderCreate(ptr::null());
        if raw.is_null() {
            return Err(MediaError::Io("encode JXL: could not create encoder".into()));
        }
        let enc = Encoder(raw);
        // Read by `run_parallel` until the encoder is destroyed (it outlives every call).
        let mut threads: usize = meta.threads.max(1);
        if threads > 1 {
            let opaque = (&mut threads as *mut usize).cast::<c_void>();
            enc.check(JxlEncoderSetParallelRunner(enc.0, run_parallel, opaque), "set parallel runner")?;
        }

        if meta.exif.is_some() {
            enc.check(JxlEncoderUseBoxes(enc.0), "use boxes")?;
        }

        // Zeroed first: JxlEncoderInitBasicInfo leaves `padding` untouched.
        let mut info: JxlBasicInfo = std::mem::zeroed();
        JxlEncoderInitBasicInfo(&mut info);
        info.xsize = w;
        info.ysize = h;
        info.bits_per_sample = 8;
        info.exponent_bits_per_sample = 0;
        info.num_color_channels = 3;
        info.uses_original_profile = 0;
        if has_alpha {
            info.num_extra_channels = 1;
            info.alpha_bits = 8;
        }
        enc.check(JxlEncoderSetBasicInfo(enc.0, &info), "set basic info")?;

        match meta.icc {
            Some(icc) => enc.check(JxlEncoderSetICCProfile(enc.0, icc.as_ptr(), icc.len()), "set ICC profile")?,
            None => {
                let mut color: JxlColorEncoding = std::mem::zeroed();
                JxlColorEncodingSetToSRGB(&mut color, 0);
                enc.check(JxlEncoderSetColorEncoding(enc.0, &color), "set color encoding")?;
            }
        }

        let settings = JxlEncoderFrameSettingsCreate(enc.0, ptr::null());
        if settings.is_null() {
            return Err(MediaError::Io("encode JXL: could not create frame settings".into()));
        }
        enc.check(JxlEncoderSetFrameDistance(settings, distance), "set distance")?;

        if let Some(exif) = meta.exif {
            let mut payload = Vec::with_capacity(4 + exif.len());
            payload.extend_from_slice(&0u32.to_be_bytes()); // TIFF header offset
            payload.extend_from_slice(exif);
            let status = JxlEncoderAddBox(enc.0, b"Exif".as_ptr().cast(), payload.as_ptr(), payload.len(), 0);
            enc.check(status, "add Exif box")?;
            JxlEncoderCloseBoxes(enc.0);
        }

        let format = JxlPixelFormat {
            num_channels: channels,
            data_type: JXL_TYPE_UINT8,
            endianness: JXL_NATIVE_ENDIAN,
            align: 0,
        };
        let status = JxlEncoderAddImageFrame(settings, &format, pixels.as_ptr().cast(), pixels.len());
        enc.check(status, "add image frame")?;
        JxlEncoderCloseInput(enc.0);

        let mut out = vec![0u8; 64 * 1024 + pixels.len() / 8];
        let mut written = 0;
        loop {
            let mut next = out.as_mut_ptr().add(written);
            let mut avail = out.len() - written;
            let status = JxlEncoderProcessOutput(enc.0, &mut next, &mut avail);
            written = out.len() - avail;
            match status {
                JXL_ENC_NEED_MORE_OUTPUT => out.resize(out.len() * 2, 0),
                _ => {
                    enc.check(status, "process output")?;
                    break;
                }
            }
        }
        out.truncate(written);
        Ok(out)
    }
}
