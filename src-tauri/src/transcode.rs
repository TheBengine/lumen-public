//! Converts a video the webview cannot play (AVI, WMV, some MKV) to H.264/AAC MP4 with Windows
//! Media Foundation, so it can play inside Lumen. The source is only read. No Tauri dependency.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{Error as WinError, Interface, GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::error::MediaError;

/// AAC at 192 kbit/s (the most Windows' encoder makes) (the encoder takes 12 000, 16 000, 20 000 or 24 000 bytes per second).
pub(crate) const AAC_BYTES_PER_SECOND: u32 = 24_000;
const MIN_VIDEO_BITRATE: u32 = 1_000_000;
/// The most the bits-per-pixel formula asks for.
const MAX_VIDEO_BITRATE: u32 = 16_000_000;
/// A copy follows the source's own bit rate up to this.
const MAX_SOURCE_BITRATE: u64 = 100_000_000;
/// Bits per pixel per frame: visually clean H.264 for playback.
const BITS_PER_PIXEL: f64 = 0.12;

const FIRST_STREAMS: u32 = 64;
pub(crate) const ALL_STREAMS: u32 = 0xFFFF_FFFE;
pub(crate) const MEDIA_SOURCE: u32 = 0xFFFF_FFFF;
pub(crate) const ENDOFSTREAM: u32 = 0x2;
pub(crate) const STREAMTICK: u32 = 0x100;

/// Why a conversion stopped without a file.
#[derive(Debug)]
pub enum TranscodeError {
    Cancelled,
    Failed(MediaError),
}

/// What Windows says about `e`, with its code: Media Foundation's own errors have no text in the
/// system's message table, so without the code the message would end in nothing.
pub(crate) fn mf_text(e: &WinError) -> String {
    let (text, code) = (e.message(), e.code().0 as u32);
    if text.trim().is_empty() {
        format!("error 0x{code:08X}")
    } else {
        format!("{} (0x{code:08X})", text.trim())
    }
}

impl From<WinError> for TranscodeError {
    fn from(e: WinError) -> Self {
        eprintln!("lumen: Media Foundation failed: {}", mf_text(&e));
        TranscodeError::Failed(MediaError::Unsupported(format!("Windows can't convert this video: {}", mf_text(&e))))
    }
}

/// COM + Media Foundation for the calling thread, released on drop.
pub(crate) struct MfSession {
    com: bool,
}

impl MfSession {
    pub(crate) fn start() -> Result<MfSession, WinError> {
        // S_FALSE (already initialised) also needs its CoUninitialize; RPC_E_CHANGED_MODE (the
        // thread is an STA) is fine to use as it is and must not be balanced.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
            if com {
                unsafe { CoUninitialize() };
            }
            return Err(e);
        }
        Ok(MfSession { com })
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            if let Err(e) = MFShutdown() {
                eprintln!("lumen: MFShutdown failed: {e}");
            }
            if self.com {
                CoUninitialize();
            }
        }
    }
}

pub(crate) fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub(crate) fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// H.264 needs even sizes.
pub(crate) fn even(n: u32) -> u32 {
    (n.max(2) + 1) & !1
}

/// H.264 bit rate for a `w`×`h` video at `fps`: the bits-per-pixel formula, or the source's own
/// bit rate (`source`, bits per second) when that is higher, up to 100 Mbit/s.
pub(crate) fn video_bitrate(w: u32, h: u32, fps: f64, source: Option<u64>) -> u32 {
    let fps = if fps.is_finite() && fps > 0.0 { fps.min(120.0) } else { 30.0 };
    let bits = w as f64 * h as f64 * fps * BITS_PER_PIXEL;
    let formula = (bits as u32).clamp(MIN_VIDEO_BITRATE, MAX_VIDEO_BITRATE);
    let follow = source.map_or(0, |s| s.min(MAX_SOURCE_BITRATE) as u32);
    formula.max(follow)
}

pub(crate) unsafe fn new_type(major: &GUID, subtype: &GUID) -> Result<IMFMediaType, WinError> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    Ok(t)
}

/// The decoded picture of `sample` copied into a plain system-memory sample with the given times.
/// Some decoders (AV1, HEVC from the Store extensions) hand out frames in graphics memory, which
/// the software H.264 encoder refuses ("invalid parameter").
pub(crate) unsafe fn in_memory(sample: &IMFSample, time: i64, duration: i64) -> Result<IMFSample, WinError> {
    let buffer = sample.ConvertToContiguousBuffer()?;
    let copy = match buffer.cast::<IMF2DBuffer>() {
        Ok(two_d) => {
            // Tightly packed rows, whatever the source's pitch or memory.
            let len = two_d.GetContiguousLength()?;
            let copy = MFCreateMemoryBuffer(len)?;
            let mut data = std::ptr::null_mut::<u8>();
            copy.Lock(&mut data, None, None)?;
            let copied = two_d.ContiguousCopyTo(std::slice::from_raw_parts_mut(data, len as usize));
            copy.Unlock()?;
            copied?;
            copy.SetCurrentLength(len)?;
            copy
        }
        Err(_) => {
            let (mut src, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
            buffer.Lock(&mut src, None, Some(&mut len))?;
            let copy = MFCreateMemoryBuffer(len);
            let result = copy.and_then(|copy| {
                let mut data = std::ptr::null_mut::<u8>();
                copy.Lock(&mut data, None, None)?;
                std::ptr::copy_nonoverlapping(src, data, len as usize);
                copy.Unlock()?;
                copy.SetCurrentLength(len)?;
                Ok(copy)
            });
            buffer.Unlock()?;
            result?
        }
    };
    let out = MFCreateSample()?;
    out.AddBuffer(&copy)?;
    out.SetSampleTime(time)?;
    out.SetSampleDuration(duration)?;
    Ok(out)
}

/// Real indices of the first video and the first audio stream.
pub(crate) unsafe fn find_streams(reader: &IMFSourceReader) -> (Option<u32>, Option<u32>) {
    let (mut video, mut audio) = (None, None);
    for i in 0..FIRST_STREAMS {
        let Ok(t) = reader.GetNativeMediaType(i, 0) else { break };
        match t.GetGUID(&MF_MT_MAJOR_TYPE) {
            Ok(g) if g == MFMediaType_Video && video.is_none() => video = Some(i),
            Ok(g) if g == MFMediaType_Audio && audio.is_none() => audio = Some(i),
            _ => {}
        }
    }
    (video, audio)
}

/// Every sound track of the file, in its order (the first is the one [`find_streams`] gives).
pub(crate) unsafe fn audio_streams(reader: &IMFSourceReader) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 0..FIRST_STREAMS {
        let Ok(t) = reader.GetNativeMediaType(i, 0) else { break };
        if t.GetGUID(&MF_MT_MAJOR_TYPE).is_ok_and(|g| g == MFMediaType_Audio) {
            out.push(i);
        }
    }
    out
}

/// Converts `source` to an MP4 at `target` (which must end in `.mp4` and not exist). `progress`
/// gets 0.0–1.0. Checks `cancel` between samples. On any error or cancel `target` is removed.
pub fn to_mp4(source: &Path, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
    let result = (|| {
        let _mf = MfSession::start()?;
        // The reader, writer and samples are dropped before `_mf` shuts Media Foundation down.
        unsafe { convert(source, target, cancel, progress) }
    })();
    if result.is_err() {
        match std::fs::remove_file(target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("lumen: could not remove partial {}: {e}", target.display()),
        }
    }
    result
}

unsafe fn convert(source: &Path, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.ok_or_else(|| WinError::from_hresult(windows::Win32::Foundation::E_POINTER))?;
    // Lets the reader convert colour, deinterlace and resize to what the encoder takes.
    // Hardware transforms stay off (reader and writer): without a Direct3D device manager they
    // hang or crash on common files, and the software path is many times faster than playback.
    attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), &attrs)?;

    let (video, audio) = find_streams(&reader);
    let Some(video) = video else {
        return Err(TranscodeError::Failed(MediaError::Unsupported("the file has no video Windows can read".into())));
    };
    reader.SetStreamSelection(ALL_STREAMS, false)?;
    reader.SetStreamSelection(video, true)?;

    // --- video: decode to NV12 at an even size ---
    let native = reader.GetNativeMediaType(video, 0)?;
    let (w, h) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
    let (w, h) = (even(w), even(h));
    let (num, den) = native.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((30, 1));
    let (num, den) = if num == 0 || den == 0 { (30, 1) } else { (num, den) };
    let want = new_type(&MFMediaType_Video, &MFVideoFormat_NV12)?;
    want.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
    reader.SetCurrentMediaType(video, None, &want)?;
    let video_in = reader.GetCurrentMediaType(video)?;

    let duration = reader
        .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION)
        .ok()
        .and_then(|pv| u64::try_from(&pv).ok())
        .filter(|d| *d > 0);
    // The video stream's own rate, else the whole file's (size over duration).
    let source_rate = native.GetUINT32(&MF_MT_AVG_BITRATE).ok().filter(|b| *b > 0).map(u64::from).or_else(|| {
        let bytes = std::fs::metadata(source).ok()?.len();
        duration.map(|d| (bytes as f64 * 8.0 / (d as f64 / 10_000_000.0)) as u64)
    });

    let writer = MFCreateSinkWriterFromURL(&HSTRING::from(target.as_os_str()), None, None)?;

    let video_out = new_type(&MFMediaType_Video, &MFVideoFormat_H264)?;
    video_out.SetUINT32(&MF_MT_AVG_BITRATE, video_bitrate(w, h, num as f64 / den as f64, source_rate))?;
    video_out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    video_out.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
    video_out.SetUINT64(&MF_MT_FRAME_RATE, pack(num, den))?;
    video_out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
    let video_sink = writer.AddStream(&video_out)?;
    writer.SetInputMediaType(video_sink, &video_in, None)?;

    // --- audio (optional): decode to PCM, encode AAC. A track Windows can't convert is left out. ---
    let mut audio_sink = None;
    if let Some(audio) = audio {
        let added = if can_copy_audio(&reader, audio) { copy_audio(&reader, &writer, audio) } else { add_audio(&reader, &writer, audio) };
        match added {
            Ok(sink) => audio_sink = Some((audio, sink)),
            Err(e) => {
                eprintln!("lumen: audio of {} left out of the converted video: {e}", source.display());
                reader.SetStreamSelection(audio, false)?;
            }
        }
    }

    writer.BeginWriting()?;
    let mut open = 1 + audio_sink.is_some() as u32;
    while open > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscodeError::Cancelled);
        }
        let (mut index, mut flags, mut time, mut sample) = (0u32, 0u32, 0i64, None);
        reader.ReadSample(ALL_STREAMS, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample))?;
        let sink = match audio_sink {
            Some((a, s)) if index == a => s,
            _ if index == video => video_sink,
            _ => continue,
        };
        if flags & STREAMTICK != 0 {
            writer.SendStreamTick(sink, time)?;
        }
        if let Some(sample) = sample {
            if sink == video_sink {
                // Frames in graphics memory (AV1/HEVC decoders) are refused by the software encoder.
                let copy = in_memory(&sample, sample.GetSampleTime()?, sample.GetSampleDuration().unwrap_or(0))?;
                writer.WriteSample(sink, &copy)?;
            } else {
                writer.WriteSample(sink, &sample)?;
            }
            if let (true, Some(d)) = (sink == video_sink, duration) {
                progress((time.max(0) as f64 / d as f64).min(1.0) as f32);
            }
        }
        if flags & ENDOFSTREAM != 0 {
            open -= 1;
        }
    }
    writer.Finalize()?;
    progress(1.0);
    Ok(())
}

/// The sound track can go into the MP4 as it is, bit for bit: AAC in raw (MP4/MKV) packets.
pub(crate) unsafe fn can_copy_audio(reader: &IMFSourceReader, audio: u32) -> bool {
    let Ok(native) = reader.GetNativeMediaType(audio, 0) else { return false };
    native.GetGUID(&MF_MT_SUBTYPE).is_ok_and(|g| g == MFAudioFormat_AAC) && native.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE).unwrap_or(0) == 0
}

/// Copies the sound track without decoding it (see [`can_copy_audio`]).
pub(crate) unsafe fn copy_audio(reader: &IMFSourceReader, writer: &IMFSinkWriter, audio: u32) -> Result<u32, WinError> {
    reader.SetStreamSelection(audio, true)?;
    let native = reader.GetNativeMediaType(audio, 0)?;
    reader.SetCurrentMediaType(audio, None, &native)?;
    let sink = writer.AddStream(&native)?;
    writer.SetInputMediaType(sink, &native, None)?;
    Ok(sink)
}

unsafe fn add_audio(reader: &IMFSourceReader, writer: &IMFSinkWriter, audio: u32) -> Result<u32, WinError> {
    reader.SetStreamSelection(audio, true)?;
    reader.SetCurrentMediaType(audio, None, &new_type(&MFMediaType_Audio, &MFAudioFormat_PCM)?)?;
    let pcm = reader.GetCurrentMediaType(audio)?;
    let rate = pcm.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
    let channels = pcm.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
    let out = new_type(&MFMediaType_Audio, &MFAudioFormat_AAC)?;
    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    // The AAC encoder takes 44.1 or 48 kHz, mono or stereo; the writer resamples the rest.
    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, if rate == 44_100 { 44_100 } else { 48_000 })?;
    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, if channels == 1 { 1 } else { 2 })?;
    out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BYTES_PER_SECOND)?;
    let sink = writer.AddStream(&out)?;
    writer.SetInputMediaType(sink, &pcm, None)?;
    Ok(sink)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_bitrate() {
        assert_eq!((even(1919), even(1080), even(1), even(0)), (1920, 1080, 2, 2));
        assert_eq!(unpack(pack(1920, 1080)), (1920, 1080));
        assert_eq!(video_bitrate(320, 240, 25.0, None), MIN_VIDEO_BITRATE);
        assert_eq!(video_bitrate(3840, 2160, 60.0, None), MAX_VIDEO_BITRATE);
        let hd = video_bitrate(1920, 1080, 30.0, None);
        assert!((7_000_000..8_000_000).contains(&hd), "{hd}");
        assert_eq!(video_bitrate(1920, 1080, f64::NAN, None), hd);
        // The source's own rate is followed up to 100 Mbit/s, never below the formula.
        assert_eq!(video_bitrate(3840, 2160, 24.0, Some(60_000_000)), 60_000_000);
        assert_eq!(video_bitrate(3840, 2160, 24.0, Some(400_000_000)), 100_000_000);
        assert_eq!(video_bitrate(1920, 1080, 30.0, Some(2_000_000)), hd);
    }

    #[test]
    fn missing_file_fails_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.mp4");
        let r = to_mp4(&dir.path().join("nope.avi"), &out, &AtomicBool::new(false), &|_| {});
        assert!(matches!(r, Err(TranscodeError::Failed(_))), "{r:?}");
        assert!(!out.exists());
    }
}

#[cfg(test)]
mod real_files {
    use super::*;

    /// `LUMEN_VIDEO_SAMPLES=<folder> cargo test --lib real_files -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a folder of sample videos"]
    fn converts_sample_videos() {
        let dir = std::path::PathBuf::from(std::env::var("LUMEN_VIDEO_SAMPLES").expect("LUMEN_VIDEO_SAMPLES"));
        let out_dir = tempfile::tempdir().unwrap();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let src = entry.unwrap().path();
            let out = out_dir.path().join(format!("{}.mp4", src.file_name().unwrap().to_string_lossy()));
            let last = std::sync::Mutex::new(0f32);
            let t = std::time::Instant::now();
            let r = to_mp4(&src, &out, &AtomicBool::new(false), &|p| *last.lock().unwrap() = p);
            let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
            println!("{}: {r:?} in {:?}, {size} bytes, progress {}", src.display(), t.elapsed(), last.lock().unwrap());
            r.unwrap();
            let head = std::fs::read(&out).unwrap();
            assert_eq!(&head[4..8], b"ftyp");
            if let Ok(keep) = std::env::var("LUMEN_VIDEO_OUT") {
                std::fs::copy(&out, std::path::Path::new(&keep).join(out.file_name().unwrap())).unwrap();
            }
        }
    }
}
