//! Video details for the player (codecs, size, frame rate, bit rates) and single frames for the
//! seek-bar preview, read with Windows Media Foundation. No Tauri dependency.

use std::path::Path;

use serde::Serialize;
use windows::core::{Error as WinError, GUID, HSTRING};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use crate::error::MediaError;
use crate::tonemap::{Hdr, Primaries, Transfer, YuvMatrix};
use crate::transcode::{even, find_streams, new_type, pack, unpack, MfSession, ALL_STREAMS, ENDOFSTREAM, MEDIA_SOURCE};

const HNS: f64 = 10_000_000.0;

fn mf_error(e: WinError) -> MediaError {
    MediaError::Unsupported(format!("Windows can't read this video: {}", crate::transcode::mf_text(&e)))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    pub duration: Option<f64>,
    pub bytes: u64,
    /// Whole-file bit rate, bits per second.
    pub bitrate: Option<u64>,
    pub video_codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub video_bitrate: Option<u32>,
    /// Clockwise display rotation in degrees.
    pub rotation: Option<u32>,
    /// "HDR10" (PQ) or "HLG" when the video says it is HDR.
    pub hdr: Option<String>,
    pub audio_codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub audio_bitrate: Option<u32>,
}

/// A codec name from a Media Foundation subtype: the known ones by name, others by their FourCC.
fn codec_name(g: &GUID) -> String {
    let known: [(&GUID, &str); 18] = [
        (&MFVideoFormat_H264, "H.264"),
        (&MFVideoFormat_HEVC, "HEVC (H.265)"),
        (&MFVideoFormat_AV1, "AV1"),
        (&MFVideoFormat_VP90, "VP9"),
        (&MFVideoFormat_VP80, "VP8"),
        (&MFVideoFormat_MPEG2, "MPEG-2"),
        (&MFVideoFormat_MP4V, "MPEG-4 Part 2"),
        (&MFVideoFormat_WMV3, "WMV 9"),
        (&MFVideoFormat_MJPG, "Motion JPEG"),
        (&MFAudioFormat_AAC, "AAC"),
        (&MFAudioFormat_MP3, "MP3"),
        (&MFAudioFormat_Dolby_AC3, "Dolby Digital (AC-3)"),
        (&MFAudioFormat_Dolby_DDPlus, "Dolby Digital Plus"),
        (&MFAudioFormat_Opus, "Opus"),
        (&MFAudioFormat_FLAC, "FLAC"),
        (&MFAudioFormat_PCM, "PCM"),
        (&MFAudioFormat_WMAudioV8, "WMA"),
        (&MFAudioFormat_WMAudioV9, "WMA Pro"),
    ];
    if let Some((_, n)) = known.iter().find(|(k, _)| *k == g) {
        return n.to_string();
    }
    let four = g.data1.to_le_bytes();
    if four.iter().all(|b| b.is_ascii_graphic()) {
        String::from_utf8_lossy(&four).trim().to_uppercase()
    } else {
        format!("{g:?}")
    }
}

/// What a video file holds.
pub fn video_info(path: &Path) -> Result<VideoInfo, MediaError> {
    let bytes = std::fs::metadata(path)?.len();
    let _mf = MfSession::start().map_err(mf_error)?;
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).map_err(mf_error)?;
        let (video, audio) = find_streams(&reader);
        let mut info = VideoInfo { bytes, ..Default::default() };
        info.duration = reader
            .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION)
            .ok()
            .and_then(|pv| u64::try_from(&pv).ok())
            .map(|d| d as f64 / HNS)
            .filter(|d| *d > 0.0);
        if let Some(d) = info.duration {
            info.bitrate = Some((bytes as f64 * 8.0 / d) as u64);
        }
        if let Some(v) = video {
            if let Ok(t) = reader.GetNativeMediaType(v, 0) {
                info.video_codec = t.GetGUID(&MF_MT_SUBTYPE).ok().map(|g| codec_name(&g));
                if let Ok(size) = t.GetUINT64(&MF_MT_FRAME_SIZE) {
                    let (w, h) = unpack(size);
                    info.width = Some(w);
                    info.height = Some(h);
                }
                info.fps = t.GetUINT64(&MF_MT_FRAME_RATE).ok().map(unpack).filter(|(_, d)| *d > 0).map(|(n, d)| n as f64 / d as f64);
                info.video_bitrate = t.GetUINT32(&MF_MT_AVG_BITRATE).ok().filter(|b| *b > 0);
                info.rotation = t.GetUINT32(&MF_MT_VIDEO_ROTATION).ok().filter(|r| *r != 0);
                info.hdr = match t.GetUINT32(&MF_MT_TRANSFER_FUNCTION).ok().map(|v| v as i32) {
                    Some(v) if v == MFVideoTransFunc_2084.0 => Some("HDR10".to_string()),
                    Some(v) if v == MFVideoTransFunc_HLG.0 => Some("HLG".to_string()),
                    _ => None,
                };
            }
        }
        if let Some(a) = audio {
            if let Ok(t) = reader.GetNativeMediaType(a, 0) {
                info.audio_codec = t.GetGUID(&MF_MT_SUBTYPE).ok().map(|g| codec_name(&g));
                info.sample_rate = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).ok();
                info.channels = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).ok();
                info.audio_bitrate = t.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).ok().filter(|b| *b > 0).map(|b| b * 8);
            }
        }
        Ok(info)
    }
}

/// The HDR signal a video stream's native media type names; `None` for SDR.
pub(crate) unsafe fn hdr_of(native: &IMFMediaType) -> Option<Hdr> {
    let transfer = match native.GetUINT32(&MF_MT_TRANSFER_FUNCTION).ok()? as i32 {
        v if v == MFVideoTransFunc_2084.0 => Transfer::Pq,
        v if v == MFVideoTransFunc_HLG.0 => Transfer::Hlg,
        _ => return None,
    };
    let primaries = match native.GetUINT32(&MF_MT_VIDEO_PRIMARIES).ok().map(|v| v as i32) {
        Some(v) if v == MFVideoPrimaries_BT709.0 => Primaries::Bt709,
        Some(v) if v == MFVideoPrimaries_DCI_P3.0 => Primaries::P3,
        _ => Primaries::Bt2020,
    };
    Some(Hdr { transfer, primaries })
}

/// How the frames of a reader set up by [`set_rgb_output`] for an HDR video are read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HdrFrames {
    hdr: Hdr,
    /// The matrix of the video's YCbCr.
    matrix: YuvMatrix,
}

/// Makes `want` (an RGB32 type) what `reader` gives for `video`, whose native type is `native`.
/// An SDR video is set up exactly as without this.
///
/// Left to itself the reader's video processor turns an HDR picture into RGB its own way: PQ
/// comes out too bright with the highlights clipped, HLG far too dark. Naming the source's own
/// transfer function and primaries on the output makes it hand the HDR signal over as it is
/// (scaled and turned as always), and [`frame_of`] then makes the SDR picture (`crate::tonemap`)
/// by the `HdrFrames` this returns. `None`: RGB32 as always (SDR, or a processor that will not
/// leave the signal alone, whose own SDR picture is used then, as before).
pub(crate) unsafe fn set_rgb_output(reader: &IMFSourceReader, video: u32, native: &IMFMediaType, want: &IMFMediaType) -> Result<Option<HdrFrames>, WinError> {
    let Some(hdr) = hdr_of(native) else {
        reader.SetCurrentMediaType(video, None, want)?;
        return Ok(None);
    };
    let transfer = native.GetUINT32(&MF_MT_TRANSFER_FUNCTION)?;
    want.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer)?;
    let primaries = native.GetUINT32(&MF_MT_VIDEO_PRIMARIES).ok();
    if let Some(p) = primaries {
        want.SetUINT32(&MF_MT_VIDEO_PRIMARIES, p)?;
    }
    let refused = match reader.SetCurrentMediaType(video, None, want) {
        // Kept only when the reader's own output type names the transfer function too.
        Ok(()) => match reader.GetCurrentMediaType(video)?.GetUINT32(&MF_MT_TRANSFER_FUNCTION) {
            Ok(t) if t == transfer => {
                let matrix = match native.GetUINT32(&MF_MT_YUV_MATRIX).ok().map(|v| v as i32) {
                    Some(v) if v == MFVideoTransferMatrix_BT709.0 => YuvMatrix::Bt709,
                    Some(v) if v == MFVideoTransferMatrix_BT601.0 => YuvMatrix::Bt601,
                    // HDR video that does not say (Matroska here) is BT.2020.
                    _ => YuvMatrix::Bt2020,
                };
                return Ok(Some(HdrFrames { hdr, matrix }));
            }
            other => format!("the output's transfer function is {other:?}"),
        },
        Err(e) => e.message(),
    };
    eprintln!("lumen: Windows would not hand over the HDR signal ({refused}); its own SDR picture is used");
    want.DeleteItem(&MF_MT_TRANSFER_FUNCTION)?;
    if primaries.is_some() {
        want.DeleteItem(&MF_MT_VIDEO_PRIMARIES)?;
    }
    reader.SetCurrentMediaType(video, None, want)?;
    Ok(None)
}

/// The picture of a decoded RGB32 sample, `w` x `h`, of a reader set up with [`set_rgb_output`],
/// which gave `hdr`: an HDR signal is tone-mapped to SDR.
///
/// Handing the signal over, the video processor makes R'G'B' of BT.2020 YCbCr with the BT.601
/// matrix (BT.709 and BT.601 video it reads right; seen on Windows 11 build 26200, at every frame
/// size, in MP4 and Matroska). That is undone here.
pub(crate) unsafe fn frame_of(sample: &IMFSample, w: u32, h: u32, hdr: Option<HdrFrames>) -> Result<image::RgbaImage, WinError> {
    let mut frame = crate::video_edit::frame_of(sample, w, h)?;
    if let Some(HdrFrames { hdr, matrix }) = hdr {
        let read_as = if matrix == YuvMatrix::Bt2020 { YuvMatrix::Bt601 } else { matrix };
        crate::tonemap::tonemap_rgba8_read_as(&mut frame, read_as, matrix, hdr);
    }
    Ok(frame)
}

/// A frame read plainly (`crate::video_edit::frame_of`) from a reader set up with
/// [`set_rgb_output`], which gave `hdr`: tone-mapped to SDR in place as [`frame_of`] does, on
/// `threads` threads (a 4K frame is eight million pixels; an export does this for every frame).
pub(crate) fn tonemap_frame(frame: &mut image::RgbaImage, hdr: HdrFrames, threads: usize) {
    let HdrFrames { hdr, matrix } = hdr;
    let read_as = if matrix == YuvMatrix::Bt2020 { YuvMatrix::Bt601 } else { matrix };
    let bytes: &mut [u8] = frame;
    let per = (bytes.len() / 4).div_ceil(threads.max(1)).max(1) * 4;
    std::thread::scope(|scope| {
        for chunk in bytes.chunks_mut(per) {
            scope.spawn(move || crate::tonemap::tonemap_rgba8_read_as(chunk, read_as, matrix, hdr));
        }
    });
}

/// The frame shown at (or just before) `seconds`, at most `max_width` wide. Lands on the nearest
/// key frame before the time, which is what a seek preview needs and keeps it fast. An HDR video's
/// frame is tone-mapped to SDR.
pub fn frame_at(path: &Path, seconds: f64, max_width: u32) -> Result<image::RgbaImage, MediaError> {
    let _mf = MfSession::start().map_err(mf_error)?;
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1).map_err(mf_error)?;
        let attrs = attrs.ok_or_else(|| mf_error(WinError::from_hresult(E_POINTER)))?;
        // The reader's video processor converts and scales to the small size.
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).map_err(mf_error)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs).map_err(mf_error)?;
        let (video, _) = find_streams(&reader);
        let video = video.ok_or_else(|| MediaError::Unsupported("no video".into()))?;
        reader.SetStreamSelection(ALL_STREAMS, false).map_err(mf_error)?;
        reader.SetStreamSelection(video, true).map_err(mf_error)?;
        let native = reader.GetNativeMediaType(video, 0).map_err(mf_error)?;
        let (nw, nh) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE).map_err(mf_error)?);
        // The video processor turns the frames upright by the file's rotation; asked for the
        // unturned size it would shrink the turned picture into it, with bars.
        let (nw, nh) = if matches!(native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360, 90 | 270) { (nh, nw) } else { (nw, nh) };
        let scale = (max_width as f64 / nw.max(1) as f64).min(1.0);
        let (w, h) = (even((nw as f64 * scale) as u32), even((nh as f64 * scale) as u32));
        // Seek first: some decoders (HEVC) refuse a seek once the output type is set. A source that
        // cannot seek is read forward to the time instead.
        let target = (seconds * HNS) as i64;
        let mut skip_to = 0i64;
        if seconds > 0.0 && reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(target)).is_err() {
            skip_to = target;
        }
        let want = new_type(&MFMediaType_Video, &MFVideoFormat_RGB32).map_err(mf_error)?;
        want.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h)).map_err(mf_error)?;
        let hdr = set_rgb_output(&reader, video, &native, &want).map_err(mf_error)?;
        let actual = reader.GetCurrentMediaType(video).map_err(mf_error)?;
        let (w, h) = unpack(actual.GetUINT64(&MF_MT_FRAME_SIZE).map_err(mf_error)?);
        // Reading forward is bounded: a preview never takes more than a few seconds of video.
        for _ in 0..(if skip_to > 0 { 2000 } else { 64 }) {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)).map_err(mf_error)?;
            if sample.is_some() && time < skip_to {
                continue;
            }
            if let Some(sample) = sample {
                return frame_of(&sample, w, h, hdr).map_err(mf_error);
            }
            if flags & ENDOFSTREAM != 0 {
                break;
            }
        }
        Err(MediaError::Decode("no frame at that time".into()))
    }
}

/// The grid's thumbnail of an HDR video, long edge at most `edge`: the frame a tenth into it,
/// tone-mapped. Windows' own thumbnail of an HDR video is the video processor's SDR picture (PQ
/// too bright with clipped highlights, HLG too dark). `None` for SDR video, whose Windows
/// thumbnail is right, and for video no frame can be read of.
pub fn hdr_thumbnail(path: &Path, edge: u32) -> Option<image::RgbaImage> {
    let _mf = MfSession::start().ok()?;
    let seconds = unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).ok()?;
        let native = reader.GetNativeMediaType(find_streams(&reader).0?, 0).ok()?;
        hdr_of(&native)?;
        crate::video_edit::duration_of(&reader).map_or(0.0, |d| d as f64 / HNS / 10.0)
    };
    match frame_at(path, seconds, edge).and_then(|frame| crate::decode::shrink_to_fit(frame, edge, fast_image_resize::FilterType::Bilinear)) {
        Ok(frame) => Some(frame),
        Err(e) => {
            eprintln!("lumen: no tone-mapped thumbnail of {} ({e}); Windows' own is used", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(video_info(&dir.path().join("x.mp4")), Err(MediaError::NotFound(_))));
    }

    /// Every reader of frames through Media Foundation: the seek preview, the editor's timeline
    /// strip and the frame grab.
    #[test]
    fn hdr_frames_from_media_foundation_are_tone_mapped() {
        use crate::tonemap::fixtures::{bars, clips, distance, ffmpeg, BARS};
        let dir = tempfile::tempdir().unwrap();
        let Some(clips) = clips(dir.path()) else { return };
        // The HDR10 film in Matroska too: Windows names fewer of its colours there.
        let mkv = dir.path().join("pq.mkv");
        ffmpeg(&["-i", clips.pq.to_str().unwrap(), "-c", "copy", mkv.to_str().unwrap()]);
        // Windows hands the signal over in 8 bits, a step of which is two to three of sRGB.
        for clip in [&clips.pq, &clips.hlg, &mkv] {
            let name = clip.file_name().unwrap().to_string_lossy().into_owned();
            let preview = match frame_at(clip, 0.5, 240) {
                Ok(frame) => frame,
                Err(e) => {
                    eprintln!("skipped: Windows can't decode HEVC here ({e})");
                    return;
                }
            };
            assert_eq!(preview.width(), 240);
            let got = bars(&preview);
            assert!(distance(&got, &BARS) <= 12, "preview of {name}: {got:?}");
            let strip = crate::video_strip::strip(clip, 2, 96, 54, &|| false).unwrap();
            for tile in 0..2 {
                let got = bars(&image::imageops::crop_imm(&strip, tile * 96, 0, 96, 54).to_image());
                assert!(distance(&got, &BARS) <= 12, "strip tile {tile} of {name}: {got:?}");
            }
            let grab = crate::video_edit::grab_frame(clip, 0.5, &crate::edit::recipe::Recipe::default(), 2).unwrap();
            // (Windows gives the coded height of HEVC in MP4, 192 rows here, HDR or not.)
            assert!(grab.width() == 320 && grab.height() >= 180, "{:?}", grab.dimensions());
            let got = bars(&grab);
            assert!(distance(&got, &BARS) <= 12, "frame grab of {name}: {got:?}");
        }
        // The grid's thumbnail of an HDR film is such a frame; an SDR film keeps Windows' own.
        let thumb = hdr_thumbnail(&clips.hlg, 200).unwrap();
        assert_eq!(thumb.width(), 200);
        assert!(distance(&bars(&thumb), &BARS) <= 12, "{:?}", bars(&thumb));
        let started = std::time::Instant::now();
        assert!(hdr_thumbnail(&clips.sdr, 200).is_none());
        println!("asking whether an SDR video is HDR took {:?}", started.elapsed());
        assert!(hdr_thumbnail(&dir.path().join("missing.mp4"), 200).is_none());
        // The SDR film is read as always, and a film stored on its side is turned upright the
        // same way whether it is HDR or not.
        let sdr = frame_at(&clips.sdr, 0.5, 240).unwrap();
        assert!(distance(&bars(&sdr), &BARS) <= 4, "{:?}", bars(&sdr));
        let turned = |clip: &Path, name: &str| {
            let out = dir.path().join(name);
            ffmpeg(&["-display_rotation", "90", "-i", clip.to_str().unwrap(), "-c", "copy", out.to_str().unwrap()]);
            frame_at(&out, 0.5, 240).unwrap()
        };
        let (sdr, hdr) = (turned(&clips.sdr, "sdr-turned.mp4"), turned(&clips.pq, "pq-turned.mp4"));
        assert_eq!(sdr.dimensions(), (180, 320));
        assert_eq!(hdr.height(), 320);
        let upright: [fn(&image::RgbaImage) -> image::RgbaImage; 2] = [|f| image::imageops::rotate90(f), |f| image::imageops::rotate270(f)];
        let back = upright.iter().find(|turn| distance(&bars(&turn(&sdr)), &BARS) <= 4).expect("the SDR film is turned by a quarter");
        assert!(distance(&bars(&back(&hdr)), &BARS) <= 12, "{:?}", bars(&back(&hdr)));
    }

    /// `LUMEN_FILE=<video> cargo test --lib video_info_real -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn video_info_real() {
        let p = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        println!("{:?}", video_info(&p).unwrap());
        for t in [0.0, 10.0, 60.0] {
            let s = std::time::Instant::now();
            let f = frame_at(&p, t, 240).unwrap();
            println!("frame at {t}: {}x{} in {:?}", f.width(), f.height(), s.elapsed());
        }
    }
}
