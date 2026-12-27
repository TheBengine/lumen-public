//! The FFmpeg engine: finds ffmpeg/ffprobe, reads what a file holds (codecs, HDR, Dolby Atmos,
//! every audio and subtitle track, chapters), decodes sound tracks the webview cannot play into
//! multichannel sidecar files, extracts embedded text subtitles as WebVTT, grabs seek-preview
//! frames and makes playable MP4 copies that keep the picture untouched. No Tauri dependency.
//!
//! ffmpeg runs as a child process (never in the UI thread, never with a console window).

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::OnceLock;
#[cfg(test)]
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::error::MediaError;
use crate::transcode::TranscodeError;

/// No console window flashes up for the child process.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Opus bit rate per channel of a decoded sound track.
const OPUS_KBPS_PER_CHANNEL: u32 = 128;
/// How often a running ffmpeg is checked for cancellation.
const POLL: Duration = Duration::from_millis(100);
/// The error code Lumen's frontend recognises when ffmpeg is not installed.
pub const MISSING: &str = "ffmpeg_missing";

#[cfg(test)]
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------------------------
// Finding ffmpeg
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// Where ffmpeg is looked for, in order: next to lumen.exe (a bundled sidecar), every folder on
/// PATH, then winget's links folder (winget installs there without always updating PATH).
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    match std::env::current_exe() {
        Ok(exe) => dirs.extend(exe.parent().map(Path::to_path_buf)),
        Err(e) => eprintln!("lumen: could not find Lumen's own folder: {e}"),
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path).filter(|p| !p.as_os_str().is_empty()));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
    }
    dirs
}

/// The first ffmpeg.exe and the first ffprobe.exe in `dirs`; both are needed.
pub(crate) fn find_in(dirs: impl IntoIterator<Item = PathBuf>) -> Option<Tools> {
    let (mut ffmpeg, mut ffprobe) = (None, None);
    for dir in dirs {
        if ffmpeg.is_none() && dir.join("ffmpeg.exe").is_file() {
            ffmpeg = Some(dir.join("ffmpeg.exe"));
        }
        if ffprobe.is_none() && dir.join("ffprobe.exe").is_file() {
            ffprobe = Some(dir.join("ffprobe.exe"));
        }
        if ffmpeg.is_some() && ffprobe.is_some() {
            break;
        }
    }
    Some(Tools { ffmpeg: ffmpeg?, ffprobe: ffprobe? })
}

/// ffmpeg and ffprobe, looked up once per run.
pub fn tools() -> Option<&'static Tools> {
    static TOOLS: OnceLock<Option<Tools>> = OnceLock::new();
    TOOLS.get_or_init(|| find_in(search_dirs())).as_ref()
}

/// The tools, or `Unsupported("ffmpeg_missing")`.
pub fn require() -> Result<&'static Tools, MediaError> {
    tools().ok_or_else(|| MediaError::Unsupported(MISSING.to_string()))
}

/// A child process without a console window and without stdin.
pub(crate) fn command(exe: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    c
}

/// Ties `child` to Lumen: it is ended when Lumen ends, however that happens (closed during a
/// conversion, a crash, the Task Manager). Without it an ffmpeg that was converting a film went on
/// at full speed with nobody to take its file. Windows does this with a job whose last handle
/// closing kills what is in it; Lumen holds the only handle and never closes it.
pub(crate) fn ends_with_lumen(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const std::ffi::c_void, size).ok()?;
        Some(job.0 as isize)
    });
    match job {
        Some(job) => unsafe {
            if let Err(e) = AssignProcessToJobObject(HANDLE(*job as *mut std::ffi::c_void), HANDLE(child.as_raw_handle())) {
                eprintln!("lumen: a helper process could not be tied to Lumen: {e}");
            }
        },
        None => eprintln!("lumen: no job for helper processes; they may outlive Lumen"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegStatus {
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

/// "8.1.1-essentials_build-www.gyan.dev" from the first line of `ffmpeg -version`.
pub(crate) fn parse_version(out: &str) -> Option<String> {
    let line = out.lines().next()?;
    let rest = line.trim().strip_prefix("ffmpeg version ")?;
    rest.split_whitespace().next().map(str::to_string)
}

fn version_of(tools: &Tools) -> Option<String> {
    let out = match command(&tools.ffmpeg).arg("-version").stdout(Stdio::piped()).stderr(Stdio::null()).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("lumen: could not run {}: {e}", tools.ffmpeg.display());
            return None;
        }
    };
    let version = parse_version(&String::from_utf8_lossy(&out.stdout));
    if version.is_none() {
        eprintln!("lumen: {} -version printed no version", tools.ffmpeg.display());
    }
    version
}

/// Whether ffmpeg was found, where, and which version.
pub fn status() -> FfmpegStatus {
    static VERSION: OnceLock<Option<String>> = OnceLock::new();
    match tools() {
        None => FfmpegStatus { available: false, path: None, version: None },
        Some(t) => FfmpegStatus {
            available: true,
            path: Some(t.ffmpeg.to_string_lossy().into_owned()),
            version: VERSION.get_or_init(|| version_of(t)).clone(),
        },
    }
}

/// The last few meaningful lines ffmpeg wrote to stderr (its error message; the final line alone
/// is often only "Error opening input files").
pub(crate) fn last_line(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return "no error message".to_string();
    }
    lines[lines.len().saturating_sub(3)..].join(" / ")
}

// ---------------------------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    pub duration: Option<f64>,
    /// Whole file, bits per second.
    pub bitrate: Option<u64>,
    pub container: String,
    pub video: Option<VideoTrack>,
    pub audio: Vec<AudioTrack>,
    pub subtitles: Vec<SubtitleTrack>,
    pub chapters: Vec<Chapter>,
    /// The file's start time (the earliest stream's), seconds; ffmpeg's outputs count from here.
    #[serde(skip)]
    pub start: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoTrack {
    /// Absolute ffprobe stream index (not part of the API).
    #[serde(skip)]
    pub index: u32,
    /// ffmpeg's codec name, e.g. "hevc" (not part of the API).
    #[serde(skip)]
    pub codec_name: String,
    pub codec: String,
    pub profile: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Shown width / height, after the pixel aspect ratio (anamorphic video).
    pub display_aspect: Option<f64>,
    pub fps: Option<f64>,
    pub bit_depth: Option<u32>,
    pub bitrate: Option<u64>,
    pub hdr: Option<String>,
    pub dolby_vision_profile: Option<u32>,
    pub web_playable: bool,
    #[serde(skip)]
    pub color_primaries: Option<String>,
    #[serde(skip)]
    pub color_transfer: Option<String>,
    #[serde(skip)]
    pub color_space: Option<String>,
    #[serde(skip)]
    pub interlaced: bool,
    /// ffmpeg's pixel format, e.g. "yuv420p10le" (not part of the API).
    #[serde(skip)]
    pub pix_fmt: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrack {
    /// Absolute ffprobe stream index.
    pub index: u32,
    /// 0-based among the audio tracks.
    pub order: u32,
    #[serde(skip)]
    pub codec_name: String,
    pub codec: String,
    pub profile: Option<String>,
    pub channels: u32,
    pub layout: Option<String>,
    pub sample_rate: Option<u32>,
    pub bitrate: Option<u64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub atmos: bool,
    pub web_playable: bool,
    /// Bits per sample of the source when it says (0: unknown).
    #[serde(skip)]
    pub bits: u32,
    #[serde(skip)]
    pub sample_fmt: Option<String>,
    #[serde(skip)]
    pub duration: Option<f64>,
    /// When the track's first sample plays in the file's timeline, seconds (a delayed track starts
    /// after 0).
    #[serde(skip)]
    pub start: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleTrack {
    pub index: u32,
    pub order: u32,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub forced: bool,
    /// Text subtitles can be shown as WebVTT; image subtitles (PGS, VobSub) cannot.
    pub text: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub start: f64,
    pub end: f64,
    pub title: Option<String>,
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|f| f.is_finite())
}

fn field_num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(num)
}

fn field_u32(v: &Value, key: &str) -> Option<u32> {
    field_num(v, key).filter(|n| *n >= 0.0 && *n <= u32::MAX as f64).map(|n| n as u32)
}

fn field_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && *s != "unknown" && *s != "N/A")
}

/// A tag, matched without regard to case ("language", "LANGUAGE", "BPS").
fn tag<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    let tags = v.get("tags")?.as_object()?;
    tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).and_then(|(_, t)| t.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

fn flag(v: &Value, key: &str) -> bool {
    v.get("disposition").and_then(|d| d.get(key)).and_then(Value::as_i64) == Some(1)
}

/// "24000/1001" or "16:9" as a number; `None` for "0/0" and the like.
fn ratio(s: &str) -> Option<f64> {
    let (a, b) = s.split_once(['/', ':'])?;
    let (a, b) = (a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?);
    (a > 0.0 && b > 0.0).then(|| a / b).filter(|r| r.is_finite())
}

/// "00:01:02.500000000" (Matroska's DURATION tag) in seconds.
fn clock(s: &str) -> Option<f64> {
    let mut total = 0.0;
    for part in s.trim().split(':') {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(total).filter(|t| t.is_finite() && *t >= 0.0)
}

fn duration_of(stream: &Value) -> Option<f64> {
    field_num(stream, "duration").or_else(|| tag(stream, "DURATION").and_then(clock)).filter(|d| *d > 0.0)
}

fn bitrate_of(v: &Value) -> Option<u64> {
    field_num(v, "bit_rate")
        .or_else(|| tag(v, "BPS").or_else(|| tag(v, "BPS-eng")).and_then(|s| s.parse::<f64>().ok()))
        .filter(|b| *b > 0.0)
        .map(|b| b as u64)
}

fn language_of(v: &Value) -> Option<String> {
    tag(v, "language").filter(|l| !l.eq_ignore_ascii_case("und")).map(str::to_string)
}

fn container_name(format_name: &str, path: &Path) -> String {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let name = match format_name.split(',').next().unwrap_or("") {
        "matroska" if ext == "webm" => "WebM",
        "matroska" => "MKV",
        "mov" => match ext.as_str() {
            "mov" | "qt" => "MOV",
            "m4a" => "M4A",
            "3gp" | "3g2" => "3GP",
            _ => "MP4",
        },
        "avi" => "AVI",
        "mpegts" => "MPEG-TS",
        "mpeg" => "MPEG-PS",
        "asf" if ext == "wma" => "WMA",
        "asf" => "WMV",
        "flv" => "FLV",
        "ogg" => "Ogg",
        "wav" => "WAV",
        "flac" => "FLAC",
        "mp3" => "MP3",
        "aac" => "AAC",
        "" => "Unknown",
        other => return other.to_ascii_uppercase(),
    };
    name.to_string()
}

pub(crate) fn video_codec_name(codec: &str) -> String {
    let name = match codec {
        "h264" => "H.264",
        "hevc" => "HEVC",
        "av1" => "AV1",
        "vp9" => "VP9",
        "vp8" => "VP8",
        "vvc" => "VVC",
        "mpeg2video" => "MPEG-2",
        "mpeg1video" => "MPEG-1",
        "mpeg4" => "MPEG-4 Part 2",
        "msmpeg4v3" => "MS MPEG-4 v3",
        "h263" => "H.263",
        "wmv3" => "WMV 9",
        "wmv2" => "WMV 8",
        "wmv1" => "WMV 7",
        "vc1" => "VC-1",
        "mjpeg" => "Motion JPEG",
        "prores" => "ProRes",
        "dnxhd" => "DNxHD",
        "ffv1" => "FFV1",
        "theora" => "Theora",
        "rawvideo" => "Raw video",
        other => return other.to_ascii_uppercase(),
    };
    name.to_string()
}

pub(crate) fn audio_codec_name(codec: &str) -> String {
    if codec.starts_with("pcm_") {
        return "PCM".to_string();
    }
    let name = match codec {
        "aac" => "AAC",
        "ac3" => "AC-3",
        "eac3" => "E-AC-3",
        "truehd" => "TrueHD",
        "mlp" => "MLP",
        "dts" => "DTS",
        "mp3" => "MP3",
        "mp2" => "MP2",
        "opus" => "Opus",
        "vorbis" => "Vorbis",
        "flac" => "FLAC",
        "alac" => "ALAC",
        "wmav1" | "wmav2" => "WMA",
        "wmapro" => "WMA Pro",
        "wmalossless" => "WMA Lossless",
        "amr_nb" => "AMR",
        "amr_wb" => "AMR-WB",
        "wavpack" => "WavPack",
        "ape" => "APE",
        "tta" => "TTA",
        other => return other.to_ascii_uppercase(),
    };
    name.to_string()
}

fn subtitle_codec_name(codec: &str) -> String {
    let name = match codec {
        "subrip" | "srt" => "SRT",
        "ass" => "ASS",
        "ssa" => "SSA",
        "webvtt" => "WebVTT",
        "mov_text" => "MP4 text",
        "text" => "Text",
        "hdmv_pgs_subtitle" => "PGS",
        "dvd_subtitle" => "VobSub",
        "dvb_subtitle" => "DVB",
        other => return other.to_ascii_uppercase(),
    };
    name.to_string()
}

/// Whether an ffmpeg pixel format has 4:2:0 chroma ("yuv420p10le", "nv12", "p010le").
fn is_420(pix_fmt: &str) -> bool {
    let p = pix_fmt.strip_suffix("le").or_else(|| pix_fmt.strip_suffix("be")).unwrap_or(pix_fmt);
    ["yuv420p", "yuvj420p", "yuva420p"].iter().any(|f| p.starts_with(f)) || matches!(p, "nv12" | "nv21" | "p010" | "p012" | "p016")
}

/// Whether the webview decodes this video stream. The codec alone is not enough: Chromium's
/// decoders only take 4:2:0 chroma, H.264 only at 8 bits (not High 10, High 4:2:2 or High 4:4:4),
/// HEVC only as Main or Main 10, VP9 only as profile 0 or 2, AV1 only as Main. Anything else (Hi10P
/// anime, camera 4:2:2 files, 4:4:4 screen captures) is converted. An unknown profile, pixel format
/// or depth is not held against the stream.
pub(crate) fn is_web_video(codec: &str, profile: Option<&str>, pix_fmt: Option<&str>, depth: Option<u32>) -> bool {
    let chroma = pix_fmt.is_none_or(is_420);
    let depth = depth.unwrap_or(8);
    let profile = profile.unwrap_or("").to_ascii_lowercase();
    let profile_ok = |allowed: &[&str]| profile.is_empty() || allowed.contains(&profile.as_str());
    chroma
        && match codec {
            "h264" => depth <= 8 && profile_ok(&["baseline", "constrained baseline", "main", "high", "progressive high", "constrained high"]),
            "hevc" => depth <= 10 && profile_ok(&["main", "main 10", "main still picture"]),
            "vp9" => depth <= 10 && profile_ok(&["profile 0", "profile 2"]),
            "av1" => depth <= 10 && profile_ok(&["main"]),
            "vp8" => depth <= 8,
            _ => false,
        }
}

pub(crate) fn is_web_audio(codec: &str) -> bool {
    matches!(codec, "aac" | "mp3" | "opus" | "vorbis" | "flac") || codec.starts_with("pcm_")
}

fn is_text_subtitle(codec: &str) -> bool {
    matches!(codec, "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "mov_text" | "text")
}

/// Bits per colour component of an ffmpeg pixel format ("yuv420p10le" -> 10, "nv12" -> 8).
pub(crate) fn pix_depth(pix_fmt: &str) -> Option<u32> {
    let p = pix_fmt.strip_suffix("le").or_else(|| pix_fmt.strip_suffix("be")).unwrap_or(pix_fmt);
    let special = match p {
        "p010" | "p210" | "p410" | "y210" | "xv30" | "v30x" | "x2rgb10" | "x2bgr10" | "nv20" => Some(10),
        "p012" | "p212" | "p412" | "y212" | "xv36" => Some(12),
        "p016" | "p216" | "p416" | "rgb48" | "bgr48" | "rgba64" | "bgra64" => Some(16),
        "nv12" | "nv21" | "nv16" | "nv24" | "nv42" => Some(8),
        _ => None,
    };
    if special.is_some() {
        return special;
    }
    if p.is_empty() {
        return None;
    }
    // Planar YUV/RGB and gray formats end in the depth when it is above 8: yuv420p10, gbrp12, gray10.
    let tail = if p.starts_with("yuv") || p.starts_with("gbr") {
        p.rsplit_once('p').map(|(_, t)| t).unwrap_or("")
    } else {
        p.strip_prefix("gray").or_else(|| p.strip_prefix("ya")).unwrap_or_default()
    };
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    if tail.starts_with('f') {
        return Some(32);
    }
    Some(digits.parse::<u32>().unwrap_or(8))
}

/// HDR format and Dolby Vision profile of a video stream.
fn hdr_of(v: &Value) -> (Option<String>, Option<u32>) {
    let side: Vec<&Value> = v.get("side_data_list").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    let kind = |s: &Value| s.get("side_data_type").and_then(Value::as_str).unwrap_or("").to_string();
    if let Some(dovi) = side.iter().find(|s| kind(s).contains("DOVI configuration record")) {
        return (Some("Dolby Vision".to_string()), field_u32(dovi, "dv_profile"));
    }
    if side.iter().any(|s| kind(s).contains("SMPTE2094-40")) {
        return (Some("HDR10+".to_string()), None);
    }
    match field_str(v, "color_transfer") {
        Some("smpte2084") => (Some("HDR10".to_string()), None),
        Some("arib-std-b67") => (Some("HLG".to_string()), None),
        _ => (None, None),
    }
}

fn video_track(v: &Value) -> VideoTrack {
    let codec_name = field_str(v, "codec_name").unwrap_or("").to_string();
    let width = field_u32(v, "width").unwrap_or(0);
    let height = field_u32(v, "height").unwrap_or(0);
    let sar = field_str(v, "sample_aspect_ratio").and_then(ratio).unwrap_or(1.0);
    let display_aspect = field_str(v, "display_aspect_ratio")
        .and_then(ratio)
        .or_else(|| (width > 0 && height > 0).then(|| width as f64 * sar / height as f64));
    let fps = field_str(v, "avg_frame_rate").and_then(ratio).or_else(|| field_str(v, "r_frame_rate").and_then(ratio));
    let pix_fmt = field_str(v, "pix_fmt").map(str::to_string);
    let bit_depth = pix_fmt
        .as_deref()
        .and_then(pix_depth)
        .or_else(|| field_u32(v, "bits_per_raw_sample").filter(|b| *b > 0));
    let (hdr, dolby_vision_profile) = hdr_of(v);
    let profile = field_str(v, "profile").map(str::to_string);
    VideoTrack {
        index: field_u32(v, "index").unwrap_or(0),
        codec: video_codec_name(&codec_name),
        web_playable: is_web_video(&codec_name, profile.as_deref(), pix_fmt.as_deref(), bit_depth),
        profile,
        width,
        height,
        display_aspect,
        fps,
        bit_depth,
        bitrate: bitrate_of(v),
        hdr,
        dolby_vision_profile,
        color_primaries: field_str(v, "color_primaries").map(str::to_string),
        color_transfer: field_str(v, "color_transfer").map(str::to_string),
        color_space: field_str(v, "color_space").map(str::to_string),
        interlaced: matches!(field_str(v, "field_order"), Some("tt" | "bb" | "tb" | "bt")),
        pix_fmt,
        codec_name,
    }
}

fn audio_track(v: &Value, order: u32) -> AudioTrack {
    let codec_name = field_str(v, "codec_name").unwrap_or("").to_string();
    let profile = field_str(v, "profile").map(str::to_string);
    let atmos = matches!(codec_name.as_str(), "eac3" | "truehd")
        && profile.as_deref().is_some_and(|p| p.to_ascii_lowercase().contains("atmos"));
    let bits = field_u32(v, "bits_per_raw_sample").filter(|b| *b > 0).or_else(|| field_u32(v, "bits_per_sample")).unwrap_or(0);
    AudioTrack {
        index: field_u32(v, "index").unwrap_or(0),
        order,
        codec: audio_codec_name(&codec_name),
        profile,
        channels: field_u32(v, "channels").unwrap_or(0),
        layout: field_str(v, "channel_layout").map(str::to_string),
        sample_rate: field_u32(v, "sample_rate").filter(|r| *r > 0),
        bitrate: bitrate_of(v),
        language: language_of(v),
        title: tag(v, "title").map(str::to_string),
        is_default: flag(v, "default"),
        atmos,
        web_playable: is_web_audio(&codec_name),
        bits,
        sample_fmt: field_str(v, "sample_fmt").map(str::to_string),
        duration: duration_of(v),
        start: field_num(v, "start_time"),
        codec_name,
    }
}

fn subtitle_track(v: &Value, order: u32) -> SubtitleTrack {
    let codec_name = field_str(v, "codec_name").unwrap_or("");
    SubtitleTrack {
        index: field_u32(v, "index").unwrap_or(0),
        order,
        codec: subtitle_codec_name(codec_name),
        language: language_of(v),
        title: tag(v, "title").map(str::to_string),
        is_default: flag(v, "default"),
        forced: flag(v, "forced"),
        text: is_text_subtitle(codec_name),
    }
}

/// Reads `ffprobe -print_format json -show_format -show_streams -show_chapters` output.
pub(crate) fn parse_probe(json: &[u8], path: &Path) -> Result<MediaProbe, MediaError> {
    let root: Value = serde_json::from_slice(json).map_err(|e| MediaError::Decode(format!("ffprobe output: {e}")))?;
    let format = root.get("format").cloned().unwrap_or(Value::Null);
    let streams: &[Value] = root.get("streams").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mut probe = MediaProbe {
        duration: field_num(&format, "duration")
            .filter(|d| *d > 0.0)
            .or_else(|| streams.iter().filter_map(duration_of).reduce(f64::max)),
        bitrate: bitrate_of(&format),
        container: container_name(field_str(&format, "format_name").unwrap_or(""), path),
        start: field_num(&format, "start_time"),
        ..Default::default()
    };
    for s in streams {
        match field_str(s, "codec_type") {
            Some("video") if probe.video.is_none() && !flag(s, "attached_pic") => probe.video = Some(video_track(s)),
            Some("audio") => {
                let order = probe.audio.len() as u32;
                probe.audio.push(audio_track(s, order));
            }
            Some("subtitle") => {
                let order = probe.subtitles.len() as u32;
                probe.subtitles.push(subtitle_track(s, order));
            }
            _ => {}
        }
    }
    if let Some(chapters) = root.get("chapters").and_then(Value::as_array) {
        for c in chapters {
            let (Some(start), Some(end)) = (field_num(c, "start_time"), field_num(c, "end_time")) else { continue };
            probe.chapters.push(Chapter { start, end, title: tag(c, "title").map(str::to_string) });
        }
    }
    Ok(probe)
}

/// What `path` holds, read by ffprobe. `Unsupported("ffmpeg_missing")` without ffmpeg.
pub fn probe(path: &Path) -> Result<MediaProbe, MediaError> {
    let tools = require()?;
    std::fs::metadata(path)?;
    let out = command(&tools.ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", "-show_chapters"])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| MediaError::Io(format!("could not start ffprobe: {e}")))?;
    if !out.status.success() {
        return Err(MediaError::Unsupported(format!("FFmpeg can't read this file: {}", last_line(&String::from_utf8_lossy(&out.stderr)))));
    }
    parse_probe(&out.stdout, path)
}

// ---------------------------------------------------------------------------------------------
// Running ffmpeg with progress and cancellation
// ---------------------------------------------------------------------------------------------

/// Seconds from an `out_time=HH:MM:SS.micro` or `out_time_us=` line of `-progress` output.
pub(crate) fn parse_out_time(line: &str) -> Option<f64> {
    let line = line.trim();
    if let Some(us) = line.strip_prefix("out_time_us=") {
        return us.parse::<i64>().ok().map(|us| us.max(0) as f64 / 1_000_000.0);
    }
    let t = line.strip_prefix("out_time=")?;
    if let Some(neg) = t.strip_prefix('-') {
        return clock(neg).map(|_| 0.0);
    }
    clock(t)
}

fn stop(child: &mut Child) {
    if let Err(e) = child.kill() {
        // Already exited is fine; anything else is worth knowing.
        if e.kind() != std::io::ErrorKind::InvalidInput {
            eprintln!("lumen: could not stop ffmpeg: {e}");
        }
    }
    if let Err(e) = child.wait() {
        eprintln!("lumen: could not wait for ffmpeg to stop: {e}");
    }
}

fn collect<T>(handle: std::thread::JoinHandle<T>, what: &str) -> Option<T> {
    match handle.join() {
        Ok(v) => Some(v),
        Err(_) => {
            eprintln!("lumen: the ffmpeg {what} reader panicked");
            None
        }
    }
}

/// Runs `ffmpeg <args>` (which name the output), reporting 0.0–1.0 progress against `duration`.
/// Polls `cancel` and kills the process when it is set.
pub(crate) fn run_ffmpeg(args: &[OsString], duration: Option<f64>, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
    let tools = require().map_err(TranscodeError::Failed)?;
    let mut child = command(&tools.ffmpeg)
        .args(["-nostdin", "-hide_banner", "-nostats", "-v", "error", "-progress", "pipe:1", "-y"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| TranscodeError::Failed(MediaError::Io(format!("could not start ffmpeg: {e}"))))?;
    ends_with_lumen(&child);
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        stop(&mut child);
        return Err(TranscodeError::Failed(MediaError::Io("ffmpeg's output could not be read".into())));
    };
    let (tx, rx) = mpsc::channel::<f64>();
    let out_reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(l) => {
                    if let Some(t) = parse_out_time(&l) {
                        if tx.send(t).is_err() {
                            break;
                        }
                    }
                }
                Err(e) => {
                    eprintln!("lumen: reading ffmpeg progress failed: {e}");
                    break;
                }
            }
        }
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Err(e) = stderr.read_to_end(&mut bytes) {
            eprintln!("lumen: reading ffmpeg errors failed: {e}");
        }
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let duration = duration.filter(|d| d.is_finite() && *d > 0.0);
    loop {
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child);
            collect(out_reader, "progress");
            collect(err_reader, "error");
            return Err(TranscodeError::Cancelled);
        }
        match rx.recv_timeout(POLL) {
            Ok(t) => {
                if let Some(d) = duration {
                    progress((t / d).clamp(0.0, 1.0) as f32);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait().map_err(|e| TranscodeError::Failed(MediaError::Io(format!("ffmpeg: {e}"))))?;
    collect(out_reader, "progress");
    let errors = collect(err_reader, "error").unwrap_or_default();
    if !status.success() {
        return Err(TranscodeError::Failed(MediaError::Decode(format!("ffmpeg: {}", last_line(&errors)))));
    }
    progress(1.0);
    Ok(())
}

fn remove_partial(target: &Path) {
    match std::fs::remove_file(target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("lumen: could not remove partial {}: {e}", target.display()),
    }
}

// ---------------------------------------------------------------------------------------------
// Sound tracks
// ---------------------------------------------------------------------------------------------

/// Lossless sources are kept lossless (FLAC); everything else becomes Opus.
pub fn is_lossless(a: &AudioTrack) -> bool {
    match a.codec_name.as_str() {
        "truehd" | "mlp" | "flac" | "alac" | "wavpack" | "ape" | "tta" | "wmalossless" => true,
        "dts" => a.profile.as_deref().is_some_and(|p| p.contains("MA")),
        c => c.starts_with("pcm_"),
    }
}

/// More than 16 bits per sample: kept as 24-bit FLAC.
fn is_high_res(a: &AudioTrack) -> bool {
    if a.bits > 0 {
        return a.bits > 16;
    }
    matches!(a.sample_fmt.as_deref(), Some("s32" | "s32p" | "flt" | "fltp" | "dbl" | "dblp" | "s64" | "s64p"))
}

/// The file extension of a decoded sidecar of `a`.
pub fn sound_ext(a: &AudioTrack) -> &'static str {
    if is_lossless(a) {
        "flac"
    } else {
        "webm"
    }
}

/// libopus only takes the Vorbis channel orders. Same speakers under another name are relabelled
/// (5.1 with side surrounds is 5.1); other named layouts are remixed to the standard layout with
/// the same channel count. Unnamed layouts are left to ffmpeg, which picks the default.
fn opus_layout_filter(a: &AudioTrack) -> Option<String> {
    let layout = a.layout.as_deref()?;
    match layout {
        "mono" | "stereo" | "3.0" | "quad" | "5.0" | "5.1" | "6.1" | "7.1" => None,
        "5.1(side)" => Some("channelmap=channel_layout=5.1".into()),
        "5.0(side)" => Some("channelmap=channel_layout=5.0".into()),
        _ => {
            let standard = match a.channels {
                1 => "mono",
                2 => "stereo",
                3 => "3.0",
                4 => "quad",
                5 => "5.0",
                6 => "5.1",
                7 => "6.1",
                8 => "7.1",
                _ => return None,
            };
            Some(format!("aformat=channel_layouts={standard}"))
        }
    }
}

/// Encoder options that keep every channel of `a`, for the output audio stream(s) `spec` names
/// ("a" for every audio stream, "a:1" for the second): FLAC (24-bit when the source has more than 16
/// bits) for lossless sources, Opus at 128 kbit/s per channel otherwise. `filters` (a filter chain
/// for the same stream) comes first.
pub(crate) fn sound_codec_args(a: &AudioTrack, spec: &str, mut filters: Vec<String>) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let opt = |name: &str| format!("-{name}:{spec}");
    if !is_lossless(a) {
        if let Some(filter) = opus_layout_filter(a) {
            filters.insert(0, filter);
        }
    }
    if !filters.is_empty() {
        args.extend([opt("filter"), filters.join(",")]);
    }
    if is_lossless(a) {
        args.extend([opt("c"), "flac".into()]);
        if is_high_res(a) {
            args.extend([opt("sample_fmt"), "s32".into(), opt("bits_per_raw_sample"), "24".into()]);
        } else {
            args.extend([opt("sample_fmt"), "s16".into()]);
        }
    } else {
        let channels = a.channels.max(1);
        args.extend([opt("c"), "libopus".into(), opt("b"), format!("{}k", OPUS_KBPS_PER_CHANNEL * channels)]);
    }
    args
}

/// Seconds of silence a sidecar of `a` starts with so that its time 0 is the file's time 0
/// (negative: seconds to cut). A track muxed with a delay (mkvmerge `--sync`, Blu-ray remuxes)
/// starts after the picture; a sidecar file has no timeline of its own, so the delay is written
/// into it as silence.
///
/// The zero point is the file's start (the earliest stream), which is where ffmpeg's outputs (the
/// playable MP4 copy too) count from, and where Chromium's demuxer puts 0 for every file that starts
/// at or before zero (in practice every MP4, MKV and WebM).
pub(crate) fn lead_in(a: &AudioTrack, file_start: Option<f64>) -> f64 {
    match a.start {
        Some(start) => start - file_start.unwrap_or(0.0),
        None => 0.0,
    }
}

/// The filters that put `lead` seconds of silence before the track (or cut `-lead` seconds off
/// its start) and then count its timestamps from 0, so a WebM sidecar starts at 0 as well.
pub(crate) fn lead_in_filters(lead: f64, sample_rate: Option<u32>) -> Vec<String> {
    if !lead.is_finite() || lead.abs() < 0.0005 {
        return Vec::new();
    }
    let samples = sample_rate.map(|r| (lead.abs() * r as f64).round() as u64);
    let shift = if lead > 0.0 {
        match samples {
            Some(n) => format!("adelay=delays={n}S:all=1"),
            None => format!("adelay=delays={:.3}:all=1", lead * 1000.0),
        }
    } else {
        match samples {
            Some(n) => format!("atrim=start_sample={n}"),
            None => format!("atrim=start={:.6}", -lead),
        }
    };
    vec![shift, "asetpts=N/SR/TB".to_string()]
}

/// How one sound track is decoded into a sidecar file.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundPlan {
    pub source: PathBuf,
    pub stream: u32,
    /// "flac" or "webm".
    pub ext: &'static str,
    pub codec_args: Vec<String>,
    pub duration: Option<f64>,
    /// Lossless tracks only: how the track plays while its copy is still being made.
    pub pcm: Option<PcmPlan>,
}

/// A lossless track as plain PCM, which plays from any moment at once (see `sound_stream`): the
/// samples its FLAC sidecar would hold, 16-bit or 24-bit like it.
#[derive(Debug, Clone, PartialEq)]
pub struct PcmPlan {
    pub rate: u32,
    pub channels: u16,
    /// 16 or 24.
    pub bits: u16,
    /// WAVEFORMATEXTENSIBLE speaker mask of the layout (0: unknown, the player assumes the usual
    /// layout with as many channels). The channels are never remixed.
    pub mask: u32,
    /// The track's start delay, seconds (see [`lead_in`]).
    pub lead: f64,
    /// Frames from the file's start to the track's end.
    pub frames: u64,
}

impl PcmPlan {
    pub fn frame_bytes(&self) -> usize {
        self.channels as usize * (self.bits as usize / 8)
    }

    /// Frames of silence before the track's first sample (0 when it starts with or before the file).
    pub fn lead_frames(&self) -> u64 {
        (self.lead.max(0.0) * self.rate as f64).round() as u64
    }
}

/// The WAVEFORMATEXTENSIBLE speaker mask of an FFmpeg layout name with `channels` channels, which
/// are in the mask's order in FFmpeg's PCM (0: no such name, or speakers WAV has no bit for).
fn wav_mask(layout: Option<&str>, channels: u32) -> u32 {
    let mask: u32 = match layout.unwrap_or("") {
        "mono" => 0x4,
        "stereo" => 0x3,
        "2.1" => 0xB,
        "3.0" => 0x7,
        "3.0(back)" => 0x103,
        "4.0" => 0x107,
        "quad" => 0x33,
        "quad(side)" => 0x603,
        "3.1" => 0xF,
        "5.0" => 0x37,
        "5.0(side)" => 0x607,
        "4.1" => 0x10F,
        "5.1" => 0x3F,
        "5.1(side)" => 0x60F,
        "6.0" => 0x707,
        "6.0(front)" => 0x6C3,
        "3.1.2" => 0x500F,
        "hexagonal" => 0x137,
        "6.1" => 0x70F,
        "6.1(back)" => 0x13F,
        "6.1(front)" => 0x6CB,
        "7.0" => 0x637,
        "7.0(front)" => 0x6C7,
        "7.1" => 0x63F,
        "7.1(wide)" => 0xFF,
        "7.1(wide-side)" => 0x6CF,
        "5.1.2" => 0x560F,
        "5.1.2(back)" => 0x503F,
        "octagonal" => 0x737,
        _ => 0,
    };
    if mask.count_ones() == channels {
        mask
    } else {
        0
    }
}

/// The PCM plan of a lossless track FLAC can hold too (at most 8 channels) whose length is known.
fn pcm_plan(a: &AudioTrack, lead: f64, duration: Option<f64>) -> Option<PcmPlan> {
    let rate = a.sample_rate.filter(|r| *r > 0)?;
    let duration = duration.filter(|d| d.is_finite() && *d > 0.0)?;
    if !is_lossless(a) || !(1..=8).contains(&a.channels) {
        return None;
    }
    Some(PcmPlan {
        rate,
        channels: a.channels as u16,
        bits: if is_high_res(a) { 24 } else { 16 },
        mask: wav_mask(a.layout.as_deref(), a.channels),
        lead,
        frames: (duration * rate as f64).ceil() as u64,
    })
}

/// The arguments that decode the planned track to PCM on stdout, from frame `start` of the file's
/// timeline. From 0 the start delay is written in as silence, exactly as in a FLAC sidecar; later
/// starts seek (ffmpeg then cuts at the nearest timestamp, which in Matroska is a millisecond).
/// None when the track has no PCM plan.
pub(crate) fn pcm_args(plan: &SoundPlan, start: u64) -> Option<Vec<OsString>> {
    let pcm = plan.pcm.as_ref()?;
    let mut args: Vec<OsString> = Vec::new();
    let mut filters: Vec<String> = Vec::new();
    if start == 0 {
        filters = lead_in_filters(pcm.lead, Some(pcm.rate));
    } else {
        args.extend(["-ss".into(), format!("{:.6}", start as f64 / pcm.rate as f64).into()]);
    }
    args.extend(["-i".into(), plan.source.clone().into_os_string(), "-map".into(), format!("0:{}", plan.stream).into()]);
    args.extend(["-map_chapters", "-1"].map(OsString::from));
    if !filters.is_empty() {
        args.extend(["-filter:a".into(), OsString::from(filters.join(","))]);
    }
    let (codec, format) = if pcm.bits == 24 { ("pcm_s24le", "s24le") } else { ("pcm_s16le", "s16le") };
    args.extend(["-c:a", codec, "-f", format, "pipe:1"].map(OsString::from));
    Some(args)
}

/// Plans the decode of audio stream `stream` (absolute index) of a probed file.
pub(crate) fn sound_plan(probe: &MediaProbe, source: &Path, stream: u32) -> Result<SoundPlan, MediaError> {
    let a = probe
        .audio
        .iter()
        .find(|a| a.index == stream)
        .ok_or_else(|| MediaError::NotFound(format!("stream {stream} of {} is not a sound track", source.display())))?;
    let lead = lead_in(a, probe.start);
    let duration = a.duration.or(probe.duration).map(|d| d + lead.max(0.0));
    Ok(SoundPlan {
        source: source.to_path_buf(),
        stream,
        ext: sound_ext(a),
        codec_args: sound_codec_args(a, "a", lead_in_filters(lead, a.sample_rate)),
        duration,
        pcm: pcm_plan(a, lead, duration),
    })
}

/// Probes `source` and plans the decode of audio stream `stream` (absolute index).
pub fn plan_sound(source: &Path, stream: u32) -> Result<SoundPlan, MediaError> {
    sound_plan(&probe(source)?, source, stream)
}

pub(crate) fn sound_args(plan: &SoundPlan, target: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-i".into(), plan.source.clone().into_os_string(), "-map".into(), format!("0:{}", plan.stream).into()];
    args.extend(["-map_chapters", "-1"].map(OsString::from));
    args.extend(plan.codec_args.iter().map(OsString::from));
    args.extend(["-f".into(), OsString::from(if plan.ext == "flac" { "flac" } else { "webm" }), target.as_os_str().to_owned()]);
    args
}

/// Decodes the planned sound track into `target`. On error or cancel `target` is removed.
pub fn decode_sound(plan: &SoundPlan, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
    let result = run_ffmpeg(&sound_args(plan, target), plan.duration, cancel, progress);
    if result.is_err() {
        remove_partial(target);
    }
    result
}

// ---------------------------------------------------------------------------------------------
// Embedded subtitles
// ---------------------------------------------------------------------------------------------

/// Only text subtitle tracks can be turned into WebVTT.
pub(crate) fn check_text_subtitle(probe: &MediaProbe, stream: u32) -> Result<(), MediaError> {
    match probe.subtitles.iter().find(|s| s.index == stream) {
        None => Err(MediaError::NotFound(format!("stream {stream} is not a subtitle track"))),
        Some(s) if !s.text => Err(MediaError::Unsupported(format!("{} subtitles are pictures and can't be shown as text", s.codec))),
        Some(_) => Ok(()),
    }
}

/// The text subtitle streams of a probed file (absolute indexes), once `stream` is known to be one.
pub(crate) fn text_subtitle_streams(probe: &MediaProbe, stream: u32) -> Result<Vec<u32>, MediaError> {
    check_text_subtitle(probe, stream)?;
    Ok(probe.subtitles.iter().filter(|s| s.text).map(|s| s.index).collect())
}

/// ffmpeg arguments that write each of `streams` of `source` as WebVTT into `dir/<stream>.vtt`.
/// Unlike a sidecar sound file, WebVTT carries its own times: each cue keeps its packet's time,
/// counted from the file's start like the sound (see [`lead_in`]), so a delayed subtitle track
/// stays delayed and needs nothing added.
pub(crate) fn subtitle_args(source: &Path, streams: &[u32], dir: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-i".into(), source.as_os_str().to_owned()];
    for s in streams {
        args.extend(["-map".into(), OsString::from(format!("0:{s}")), "-c:s".into(), "webvtt".into(), "-f".into(), "webvtt".into()]);
        args.push(dir.join(format!("{s}.vtt")).into_os_string());
    }
    args
}

/// Every one of `streams` (text subtitle streams, absolute indexes) of `source` as WebVTT, read in
/// one pass: their packets are spread over the whole file, so ffmpeg reads all of it once instead of
/// once per track. The files are written into `dir` (which must exist). Cancellable; `progress`
/// gets 0.0–1.0 against `duration`.
pub fn extract_subtitles(
    source: &Path,
    streams: &[u32],
    duration: Option<f64>,
    dir: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<HashMap<u32, String>, TranscodeError> {
    run_ffmpeg(&subtitle_args(source, streams, dir), duration, cancel, progress)?;
    let mut out = HashMap::new();
    for &s in streams {
        let file = dir.join(format!("{s}.vtt"));
        let bytes = std::fs::read(&file).map_err(|e| TranscodeError::Failed(MediaError::Io(format!("reading {}: {e}", file.display()))))?;
        let vtt = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("lumen: subtitles {s} of {} are not valid UTF-8; odd characters replaced", source.display());
                String::from_utf8_lossy(e.as_bytes()).into_owned()
            }
        };
        out.insert(s, vtt);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Seek-preview frames
// ---------------------------------------------------------------------------------------------

/// Runs `ffmpeg <args>` that write their result to stdout and returns it. Polls `cancelled` and
/// kills the process as soon as it turns true.
pub(crate) fn capture(args: &[OsString], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, TranscodeError> {
    let tools = require().map_err(TranscodeError::Failed)?;
    let mut child = command(&tools.ffmpeg)
        .args(["-nostdin", "-hide_banner", "-v", "error"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| TranscodeError::Failed(MediaError::Io(format!("could not start ffmpeg: {e}"))))?;
    ends_with_lumen(&child);
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        stop(&mut child);
        return Err(TranscodeError::Failed(MediaError::Io("ffmpeg's output could not be read".into())));
    };
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Err(e) = stdout.read_to_end(&mut bytes) {
            eprintln!("lumen: reading ffmpeg output failed: {e}");
        }
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Err(e) = stderr.read_to_end(&mut bytes) {
            eprintln!("lumen: reading ffmpeg errors failed: {e}");
        }
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let status = loop {
        if cancelled() {
            stop(&mut child);
            collect(out_reader, "output");
            collect(err_reader, "error");
            return Err(TranscodeError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => {
                stop(&mut child);
                collect(out_reader, "output");
                collect(err_reader, "error");
                return Err(TranscodeError::Failed(MediaError::Io(format!("ffmpeg: {e}"))));
            }
        }
    };
    let bytes = collect(out_reader, "output").unwrap_or_default();
    let errors = collect(err_reader, "error").unwrap_or_default();
    if !status.success() || bytes.is_empty() {
        return Err(TranscodeError::Failed(MediaError::Decode(format!("ffmpeg frame: {}", last_line(&errors)))));
    }
    Ok(bytes)
}

/// The HDR signal in ffprobe's `-show_entries stream=color_transfer,color_primaries` JSON of one
/// video stream; `None` for SDR.
pub(crate) fn parse_video_hdr(json: &[u8]) -> Option<crate::tonemap::Hdr> {
    let root: Value = serde_json::from_slice(json).ok()?;
    let stream = root.get("streams")?.as_array()?.first()?;
    crate::tonemap::Hdr::from_names(field_str(stream, "color_transfer"), field_str(stream, "color_primaries"))
}

/// The HDR signal (PQ or HLG, and its primaries) of the first video stream of `path`; `None` for
/// SDR, and when ffprobe can't say. ffprobe reads the file's header (about 40 ms); the answer is
/// remembered per file version.
pub fn video_hdr(path: &Path) -> Option<crate::tonemap::Hdr> {
    type Known = std::sync::Mutex<lru::LruCache<(PathBuf, i64, u64), Option<crate::tonemap::Hdr>>>;
    static KNOWN: OnceLock<Known> = OnceLock::new();
    let tools = tools()?;
    let md = std::fs::metadata(path).ok()?;
    let key = (path.to_path_buf(), crate::scan::modified_ms(&md), md.len());
    let known = KNOWN.get_or_init(|| std::sync::Mutex::new(lru::LruCache::new(std::num::NonZeroUsize::MIN.saturating_add(255))));
    if let Some(hit) = known.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *hit;
    }
    let out = command(&tools.ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=color_transfer,color_primaries", "-print_format", "json"])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let hdr = match out {
        Ok(out) if out.status.success() => parse_video_hdr(&out.stdout),
        Ok(out) => {
            eprintln!("lumen: ffprobe could not read the colours of {}: {}", path.display(), last_line(&String::from_utf8_lossy(&out.stderr)));
            return None;
        }
        Err(e) => {
            eprintln!("lumen: could not start ffprobe: {e}");
            return None;
        }
    };
    known.lock().unwrap_or_else(|e| e.into_inner()).put(key, hdr);
    hdr
}

/// A JPEG of the frame at `seconds`, `width` pixels wide (for videos Media Foundation can't read).
/// Stops (`Cancelled`) as soon as `cancelled` turns true: a newer preview is wanted.
///
/// An HDR video's frame is tone-mapped to SDR: ffmpeg hands the scaled frame over as the HDR signal
/// in 16 bits and `crate::tonemap` does the rest, so it does not matter whether this ffmpeg build
/// has the zscale and tonemap filters, and the preview looks the same as Media Foundation's. An
/// SDR video's JPEG comes from ffmpeg as before.
pub fn frame_jpeg(path: &Path, seconds: f64, width: u32, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, TranscodeError> {
    frame_jpeg_from(path, seconds, width, false, cancelled)
}

/// As [`frame_jpeg`], but the key frame at or just before `seconds` instead of the exact frame:
/// nothing between the key frame and `seconds` is decoded, which is most of the time a frame of a
/// 4K HEVC film takes. For the hover preview, where the exact frame does not matter.
pub fn key_frame_jpeg(path: &Path, seconds: f64, width: u32, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, TranscodeError> {
    frame_jpeg_from(path, seconds, width, true, cancelled)
}

fn frame_jpeg_from(path: &Path, seconds: f64, width: u32, key_frame: bool, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, TranscodeError> {
    // -copyts: otherwise the key frame gets a time before zero and ffmpeg drops it and all that
    // follows, decoding them one by one, until `seconds`. One thread: more of them only start on
    // the frames after the key frame. (`-skip_frame nokey` is as fast, but gives a later key frame,
    // 20 s off, in HEVC with more than 128 frames between them.)
    let mut args = if key_frame { os(&["-copyts", "-threads", "1", "-noaccurate_seek"]) } else { Vec::new() };
    args.extend(os(&["-ss", &format!("{:.3}", seconds.max(0.0)), "-i"]));
    args.push(path.as_os_str().to_owned());
    if let Some(hdr) = video_hdr(path) {
        args.extend(os(&["-map", "0:v:0", "-frames:v", "1", "-vf", &format!("scale={width}:-2,format=rgb48le"), "-f", "rawvideo", "-"]));
        let raw = capture(&args, cancelled)?;
        let row = width as usize * 6;
        let frame = (row > 0 && raw.len() % row == 0)
            .then(|| image::RgbaImage::from_raw(width, (raw.len() / row) as u32, crate::tonemap::tonemap_rgb48le(&raw, hdr)))
            .flatten()
            .ok_or_else(|| TranscodeError::Failed(MediaError::Decode(format!("ffmpeg frame: {} bytes are not rows of {width} pixels", raw.len()))))?;
        return Ok(crate::decode::encode_jpeg(&frame, 80, [0, 0, 0]));
    }
    args.extend(os(&["-map", "0:v:0", "-frames:v", "1", "-vf", &format!("scale={width}:-2"), "-q:v", "4", "-f", "image2pipe", "-c:v", "mjpeg", "-"]));
    capture(&args, cancelled)
}

// ---------------------------------------------------------------------------------------------
// Playable copies
// ---------------------------------------------------------------------------------------------

/// Whether the picture goes into the MP4 untouched: only when the webview decodes it (codec,
/// profile, chroma and depth; see [`is_web_video`]) and MP4 can hold it (VP8 can't).
fn copies_video(v: &VideoTrack) -> bool {
    v.web_playable && matches!(v.codec_name.as_str(), "h264" | "hevc" | "av1" | "vp9")
}

/// Audio codecs that go into the MP4 untouched (web-playable and allowed in MP4).
fn copies_audio(codec: &str) -> bool {
    matches!(codec, "aac" | "mp3" | "opus" | "flac")
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// ffmpeg arguments for a playable MP4 copy of `source`: the picture is copied when the webview
/// decodes it (keeping 10-bit, HDR metadata and the full bit rate); otherwise it is encoded with
/// x265 at CRF 18 in 4:2:0, keeping 10-bit (and deeper) as 10-bit and the colour metadata. Every
/// sound track is kept, in the file's order (so the player can still switch between them): copied
/// when it plays, otherwise decoded keeping every channel (FLAC for lossless, Opus otherwise). The
/// file's default track stays the default.
pub(crate) fn playable_args(probe: &MediaProbe, source: &Path, target: &Path) -> Result<Vec<OsString>, MediaError> {
    let video = probe.video.as_ref().ok_or_else(|| MediaError::Unsupported("the file has no video".into()))?;
    let mut args: Vec<OsString> = vec!["-i".into(), source.as_os_str().to_owned(), "-map".into(), format!("0:{}", video.index).into()];
    for a in &probe.audio {
        args.extend(["-map".into(), OsString::from(format!("0:{}", a.index))]);
    }
    let copy = copies_video(video);
    if copy {
        args.extend(os(&["-c:v", "copy"]));
    } else {
        let ten_bit = video.bit_depth.is_some_and(|d| d > 8);
        let mut filters = Vec::new();
        if video.interlaced {
            filters.push("bwdif=mode=send_frame:parity=auto:deint=interlaced".to_string());
        }
        if video.width % 2 == 1 || video.height % 2 == 1 {
            filters.push("scale=trunc(iw/2)*2:trunc(ih/2)*2".to_string());
        }
        if !filters.is_empty() {
            args.extend(["-vf".into(), OsString::from(filters.join(","))]);
        }
        args.extend(os(&["-c:v", "libx265", "-preset", "medium", "-crf", "18", "-x265-params", "log-level=error"]));
        args.extend(os(&["-pix_fmt", if ten_bit { "yuv420p10le" } else { "yuv420p" }]));
        args.extend(os(&["-profile:v", if ten_bit { "main10" } else { "main" }]));
        for (opt, value) in [("-color_primaries", &video.color_primaries), ("-color_trc", &video.color_transfer), ("-colorspace", &video.color_space)] {
            if let Some(v) = value {
                args.extend([OsString::from(opt), OsString::from(v)]);
            }
        }
    }
    // Chromium and Windows expect hvc1 (parameter sets in the header) for HEVC in MP4; the copied
    // H.264/AV1/VP9 keep their own tag.
    if !copy || video.codec_name == "hevc" {
        args.extend(os(&["-tag:v", "hvc1"]));
    }
    let default = probe.audio.iter().position(|a| a.is_default).unwrap_or(0);
    for (n, a) in probe.audio.iter().enumerate() {
        if copies_audio(&a.codec_name) {
            args.extend([OsString::from(format!("-c:a:{n}")), "copy".into()]);
        } else {
            args.extend(sound_codec_args(a, &format!("a:{n}"), Vec::new()).into_iter().map(OsString::from));
        }
        args.extend([OsString::from(format!("-disposition:a:{n}")), OsString::from(if n == default { "default" } else { "0" })]);
    }
    args.extend(os(&["-sn", "-dn", "-movflags", "+faststart", "-f", "mp4"]));
    args.push(target.as_os_str().to_owned());
    Ok(args)
}

/// Makes a playable MP4 copy of `source` at `target` (see [`playable_args`]). `progress` gets
/// 0.0–1.0. On any error or cancel `target` is removed.
pub fn to_playable_mp4(source: &Path, target: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), TranscodeError> {
    let result = probe(source)
        .and_then(|p| Ok((playable_args(&p, source, target)?, p.duration)))
        .map_err(TranscodeError::Failed)
        .and_then(|(args, duration)| run_ffmpeg(&args, duration, cancel, progress));
    if result.is_err() {
        remove_partial(target);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_progress_lines() {
        assert_eq!(
            parse_version("ffmpeg version 8.1.1-essentials_build-www.gyan.dev Copyright (c) 2000-2026\nbuilt with gcc").as_deref(),
            Some("8.1.1-essentials_build-www.gyan.dev")
        );
        assert_eq!(parse_version("something else"), None);
        assert_eq!(parse_out_time("out_time=00:01:02.500000"), Some(62.5));
        assert_eq!(parse_out_time("out_time_us=1500000"), Some(1.5));
        assert_eq!(parse_out_time("out_time=N/A"), None);
        assert_eq!(parse_out_time("out_time=-00:00:00.023220"), Some(0.0));
        assert_eq!(parse_out_time("progress=continue"), None);
        assert_eq!(clock("00:00:03.000000000"), Some(3.0));
    }

    #[test]
    fn finds_tools_in_order_and_needs_both() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("ffmpeg.exe"), b"").unwrap();
        assert_eq!(find_in([a.path().to_path_buf()]), None);
        std::fs::write(b.path().join("ffmpeg.exe"), b"").unwrap();
        std::fs::write(b.path().join("ffprobe.exe"), b"").unwrap();
        let t = find_in([a.path().to_path_buf(), b.path().to_path_buf()]).unwrap();
        assert_eq!(t.ffmpeg, a.path().join("ffmpeg.exe"));
        assert_eq!(t.ffprobe, b.path().join("ffprobe.exe"));
        assert_eq!(find_in(Vec::<PathBuf>::new()), None);
    }

    #[test]
    fn pixel_format_depths() {
        for (p, d) in [
            ("yuv420p", 8),
            ("yuvj420p", 8),
            ("yuv410p", 8),
            ("nv12", 8),
            ("yuv420p10le", 10),
            ("yuv422p10be", 10),
            ("p010le", 10),
            ("yuv444p12le", 12),
            ("gbrp10le", 10),
            ("gray10le", 10),
            ("gray", 8),
            ("rgb24", 8),
            ("rgb48le", 16),
            ("yuv420p16le", 16),
        ] {
            assert_eq!(pix_depth(p), Some(d), "{p}");
        }
    }

    #[test]
    fn container_names() {
        assert_eq!(container_name("matroska,webm", Path::new("a.mkv")), "MKV");
        assert_eq!(container_name("matroska,webm", Path::new("a.WEBM")), "WebM");
        assert_eq!(container_name("mov,mp4,m4a,3gp,3g2,mj2", Path::new("a.mp4")), "MP4");
        assert_eq!(container_name("mov,mp4,m4a,3gp,3g2,mj2", Path::new("a.mov")), "MOV");
        assert_eq!(container_name("mpegts", Path::new("a.m2ts")), "MPEG-TS");
        assert_eq!(container_name("rm", Path::new("a.rm")), "RM");
    }

    fn sample_json() -> Vec<u8> {
        serde_json::json!({
            "format": { "format_name": "matroska,webm", "duration": "7200.5", "bit_rate": "40000000" },
            "streams": [
                { "index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10", "width": 3840, "height": 1608,
                  "sample_aspect_ratio": "1:1", "display_aspect_ratio": "160:67", "pix_fmt": "yuv420p10le",
                  "avg_frame_rate": "24000/1001", "color_transfer": "smpte2084", "color_primaries": "bt2020", "color_space": "bt2020nc",
                  "side_data_list": [{ "side_data_type": "DOVI configuration record", "dv_profile": 8, "dv_level": 6 }],
                  "tags": { "BPS": "35000000" }, "disposition": { "default": 1 } },
                { "index": 1, "codec_type": "audio", "codec_name": "truehd", "profile": "Dolby TrueHD + Dolby Atmos",
                  "channels": 8, "channel_layout": "7.1", "sample_rate": "48000", "sample_fmt": "s32", "bits_per_raw_sample": "24",
                  "tags": { "language": "eng", "title": "Atmos" }, "disposition": { "default": 1 } },
                { "index": 2, "codec_type": "audio", "codec_name": "eac3", "profile": "Dolby Digital Plus + Dolby Atmos",
                  "channels": 6, "channel_layout": "5.1(side)", "sample_rate": "48000", "bit_rate": "768000",
                  "tags": { "LANGUAGE": "dan" }, "disposition": { "default": 0 } },
                { "index": 3, "codec_type": "audio", "codec_name": "dts", "profile": "DTS-HD MA", "channels": 6,
                  "channel_layout": "5.1(side)", "sample_fmt": "s32p", "bits_per_raw_sample": "24", "tags": { "language": "und" } },
                { "index": 4, "codec_type": "audio", "codec_name": "aac", "profile": "LC", "channels": 2, "channel_layout": "stereo" },
                { "index": 5, "codec_type": "subtitle", "codec_name": "hdmv_pgs_subtitle", "tags": { "language": "eng" },
                  "disposition": { "default": 0, "forced": 1 } },
                { "index": 6, "codec_type": "subtitle", "codec_name": "subrip", "tags": { "language": "dan", "title": "Danish" } },
                { "index": 7, "codec_type": "video", "codec_name": "mjpeg", "disposition": { "attached_pic": 1 } }
            ],
            "chapters": [{ "start_time": "0.000000", "end_time": "600.000000", "tags": { "title": "Chapter 1" } }]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn parses_tracks_hdr_atmos_and_chapters() {
        let p = parse_probe(&sample_json(), Path::new("movie.mkv")).unwrap();
        assert_eq!(p.container, "MKV");
        assert_eq!(p.duration, Some(7200.5));
        assert_eq!(p.bitrate, Some(40_000_000));
        let v = p.video.as_ref().unwrap();
        assert_eq!((v.codec.as_str(), v.profile.as_deref(), v.width, v.height), ("HEVC", Some("Main 10"), 3840, 1608));
        assert_eq!(v.bit_depth, Some(10));
        assert_eq!(v.hdr.as_deref(), Some("Dolby Vision"));
        assert_eq!(v.dolby_vision_profile, Some(8));
        assert_eq!(v.bitrate, Some(35_000_000));
        assert!((v.fps.unwrap() - 23.976).abs() < 0.001);
        assert!((v.display_aspect.unwrap() - 2.388).abs() < 0.001);
        assert!(v.web_playable);
        assert_eq!(p.audio.len(), 4);
        let th = &p.audio[0];
        assert_eq!((th.index, th.order, th.codec.as_str(), th.channels), (1, 0, "TrueHD", 8));
        assert!(th.atmos && th.is_default && !th.web_playable);
        assert_eq!(th.language.as_deref(), Some("eng"));
        assert_eq!(th.title.as_deref(), Some("Atmos"));
        let dd = &p.audio[1];
        assert_eq!((dd.codec.as_str(), dd.layout.as_deref(), dd.bitrate), ("E-AC-3", Some("5.1(side)"), Some(768_000)));
        assert!(dd.atmos && !dd.is_default);
        assert_eq!(dd.language.as_deref(), Some("dan"));
        assert_eq!(p.audio[2].language, None);
        assert!(!p.audio[2].atmos);
        assert!(p.audio[3].web_playable);
        assert_eq!(p.subtitles.len(), 2);
        assert_eq!((p.subtitles[0].codec.as_str(), p.subtitles[0].text, p.subtitles[0].forced), ("PGS", false, true));
        assert_eq!((p.subtitles[1].index, p.subtitles[1].order, p.subtitles[1].text), (6, 1, true));
        assert_eq!(p.chapters, vec![Chapter { start: 0.0, end: 600.0, title: Some("Chapter 1".into()) }]);
        // The API is camelCase and leaves the internal fields out.
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["video"]["dolbyVisionProfile"], 8);
        assert_eq!(json["video"]["bitDepth"], 10);
        assert_eq!(json["audio"][0]["isDefault"], true);
        assert_eq!(json["audio"][0]["webPlayable"], false);
        assert_eq!(json["audio"][0]["sampleRate"], 48000);
        assert!(json["audio"][0].get("codecName").is_none());
        assert!(json["video"].get("colorTransfer").is_none());
        assert_eq!(json["subtitles"][0]["isDefault"], false);
    }

    #[test]
    fn hdr_kinds() {
        let hdr = |v: serde_json::Value| hdr_of(&v).0;
        assert_eq!(hdr(serde_json::json!({ "color_transfer": "smpte2084" })).as_deref(), Some("HDR10"));
        assert_eq!(hdr(serde_json::json!({ "color_transfer": "arib-std-b67" })).as_deref(), Some("HLG"));
        assert_eq!(hdr(serde_json::json!({ "color_transfer": "bt709" })), None);
        assert_eq!(
            hdr(serde_json::json!({ "color_transfer": "smpte2084",
                "side_data_list": [{ "side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)" }] }))
            .as_deref(),
            Some("HDR10+")
        );
        let (kind, profile) = hdr_of(&serde_json::json!({ "side_data_list": [{ "side_data_type": "DOVI configuration record", "dv_profile": 5 }] }));
        assert_eq!((kind.as_deref(), profile), (Some("Dolby Vision"), Some(5)));
    }

    #[test]
    fn reads_the_hdr_signal_of_a_video_stream() {
        use crate::tonemap::{Hdr, Primaries, Transfer};
        let hdr = |json: &str| parse_video_hdr(json.as_bytes());
        assert_eq!(
            hdr(r#"{"programs":[],"streams":[{"color_transfer":"smpte2084","color_primaries":"bt2020"}]}"#),
            Some(Hdr { transfer: Transfer::Pq, primaries: Primaries::Bt2020 })
        );
        assert_eq!(hdr(r#"{"streams":[{"color_transfer":"arib-std-b67"}]}"#), Some(Hdr { transfer: Transfer::Hlg, primaries: Primaries::Bt2020 }));
        assert_eq!(hdr(r#"{"streams":[{"color_transfer":"bt709","color_primaries":"bt709"}]}"#), None);
        // No colour named, no video stream, no JSON.
        assert_eq!(hdr(r#"{"streams":[{}]}"#), None);
        assert_eq!(hdr(r#"{"streams":[]}"#), None);
        assert_eq!(hdr(""), None);
    }

    fn track(codec: &str, profile: Option<&str>, channels: u32, layout: Option<&str>, bits: u32, fmt: &str) -> AudioTrack {
        AudioTrack {
            codec_name: codec.into(),
            profile: profile.map(String::from),
            channels,
            layout: layout.map(String::from),
            bits,
            sample_fmt: Some(fmt.into()),
            ..Default::default()
        }
    }

    #[test]
    fn sound_formats_keep_every_channel() {
        let truehd = track("truehd", None, 8, Some("7.1"), 24, "s32");
        assert_eq!(sound_ext(&truehd), "flac");
        assert_eq!(sound_codec_args(&truehd, "a", vec![]), ["-c:a", "flac", "-sample_fmt:a", "s32", "-bits_per_raw_sample:a", "24"]);
        // The second audio stream of an output, with a filter chain of its own.
        assert_eq!(
            sound_codec_args(&truehd, "a:1", vec!["asetpts=N/SR/TB".into()]),
            ["-filter:a:1", "asetpts=N/SR/TB", "-c:a:1", "flac", "-sample_fmt:a:1", "s32", "-bits_per_raw_sample:a:1", "24"]
        );
        let flac16 = track("flac", None, 2, Some("stereo"), 16, "s16");
        assert_eq!(sound_codec_args(&flac16, "a", vec![]), ["-c:a", "flac", "-sample_fmt:a", "s16"]);
        let ma = track("dts", Some("DTS-HD MA"), 6, Some("5.1(side)"), 24, "s32p");
        assert!(is_lossless(&ma));
        let core = track("dts", Some("DTS"), 6, Some("5.1(side)"), 0, "fltp");
        assert!(!is_lossless(&core));
        assert_eq!(sound_ext(&core), "webm");
        assert_eq!(sound_codec_args(&core, "a", vec![]), ["-filter:a", "channelmap=channel_layout=5.1", "-c:a", "libopus", "-b:a", "768k"]);
        // The layout fix comes before the start delay.
        assert_eq!(sound_codec_args(&core, "a", vec!["adelay=delays=9600S:all=1".into()])[1], "channelmap=channel_layout=5.1,adelay=delays=9600S:all=1");
        let eac3 = track("eac3", None, 8, Some("7.1"), 0, "fltp");
        assert_eq!(sound_codec_args(&eac3, "a", vec![]), ["-c:a", "libopus", "-b:a", "1024k"]);
        let wide = track("ac3", None, 8, Some("7.1(wide)"), 0, "fltp");
        assert_eq!(sound_codec_args(&wide, "a", vec![])[1], "aformat=channel_layouts=7.1");
        let pcm = track("pcm_s24le", None, 8, None, 24, "s32");
        assert!(is_lossless(&pcm));
        let float = track("pcm_f32le", None, 2, None, 0, "flt");
        assert!(is_high_res(&float));
    }

    #[test]
    fn text_subtitles_only() {
        let p = parse_probe(&sample_json(), Path::new("m.mkv")).unwrap();
        assert!(matches!(check_text_subtitle(&p, 5), Err(MediaError::Unsupported(_))));
        assert!(check_text_subtitle(&p, 6).is_ok());
        assert!(matches!(check_text_subtitle(&p, 1), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn playable_args_copy_or_encode() {
        let mut p = parse_probe(&sample_json(), Path::new("m.mkv")).unwrap();
        let s = |args: Vec<OsString>| args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
        let copy = s(playable_args(&p, Path::new("C:\\m.mkv"), Path::new("C:\\o.mp4")).unwrap());
        // HEVC Main 10 is copied, and every sound track is kept in order: TrueHD (the default) and
        // DTS-HD MA as 24-bit FLAC, E-AC-3 as Opus, AAC copied.
        assert!(copy.starts_with("-i C:\\m.mkv -map 0:0 -map 0:1 -map 0:2 -map 0:3 -map 0:4 -c:v copy -tag:v hvc1 "), "{copy}");
        assert!(copy.contains("-c:a:0 flac -sample_fmt:a:0 s32 -bits_per_raw_sample:a:0 24 -disposition:a:0 default"), "{copy}");
        assert!(copy.contains("-filter:a:1 channelmap=channel_layout=5.1 -c:a:1 libopus -b:a:1 768k -disposition:a:1 0"), "{copy}");
        assert!(copy.contains("-c:a:2 flac -sample_fmt:a:2 s32 -bits_per_raw_sample:a:2 24 -disposition:a:2 0"), "{copy}");
        assert!(copy.contains("-c:a:3 copy -disposition:a:3 0"), "{copy}");
        assert!(copy.ends_with("-sn -dn -movflags +faststart -f mp4 C:\\o.mp4"), "{copy}");
        // A picture the webview can't decode is encoded with x265, keeping 10-bit and the colours.
        let v = p.video.as_mut().unwrap();
        v.codec_name = "mpeg2video".into();
        v.web_playable = false;
        v.interlaced = true;
        p.audio[0].is_default = false;
        p.audio.swap(0, 3);
        let enc = s(playable_args(&p, Path::new("C:\\m.mkv"), Path::new("C:\\o.mp4")).unwrap());
        assert!(enc.contains("-vf bwdif=mode=send_frame:parity=auto:deint=interlaced -c:v libx265 -preset medium -crf 18"), "{enc}");
        assert!(enc.contains("-pix_fmt yuv420p10le -profile:v main10 -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc -tag:v hvc1"), "{enc}");
        // No default track: the first one (now AAC) is the default.
        assert!(enc.contains("-map 0:0 -map 0:4 -map 0:2"), "{enc}");
        assert!(enc.contains("-c:a:0 copy -disposition:a:0 default"), "{enc}");
        // H.264 High 10: a codec the webview knows, a profile it can't decode. Encoded too.
        let v = p.video.as_mut().unwrap();
        (v.codec_name, v.profile, v.interlaced) = ("h264".into(), Some("High 10".into()), false);
        v.web_playable = is_web_video("h264", Some("High 10"), Some("yuv420p10le"), Some(10));
        let hi10 = s(playable_args(&p, Path::new("a"), Path::new("b")).unwrap());
        assert!(hi10.contains("-c:v libx265") && !hi10.contains("-c:v copy"), "{hi10}");
        p.audio.clear();
        let silent = s(playable_args(&p, Path::new("a"), Path::new("b")).unwrap());
        assert!(!silent.contains("-map 0:4") && !silent.contains("-c:a"), "{silent}");
        p.video = None;
        assert!(matches!(playable_args(&p, Path::new("a"), Path::new("b")), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn web_video_needs_a_profile_chroma_and_depth_chromium_decodes() {
        let web = |codec: &str, profile: &str, pix: &str| is_web_video(codec, Some(profile), Some(pix), pix_depth(pix));
        assert!(web("h264", "High", "yuv420p"));
        assert!(web("h264", "Constrained Baseline", "yuvj420p"));
        assert!(!web("h264", "High 10", "yuv420p10le"));
        assert!(!web("h264", "High 4:2:2", "yuv422p"));
        assert!(!web("h264", "High 4:4:4 Predictive", "yuv444p"));
        // A profile that sounds fine with a pixel format that is not.
        assert!(!web("h264", "High", "yuv444p"));
        assert!(web("hevc", "Main", "yuv420p"));
        assert!(web("hevc", "Main 10", "yuv420p10le"));
        assert!(!web("hevc", "Rext", "yuv422p10le"));
        assert!(!web("hevc", "Rext", "yuv420p12le"));
        assert!(web("vp9", "Profile 0", "yuv420p"));
        assert!(web("vp9", "Profile 2", "yuv420p10le"));
        assert!(!web("vp9", "Profile 1", "yuv444p"));
        assert!(!web("vp9", "Profile 3", "yuv444p10le"));
        assert!(web("av1", "Main", "yuv420p10le"));
        assert!(!web("av1", "High", "yuv444p"));
        assert!(!web("av1", "Professional", "yuv422p10le"));
        assert!(web("vp8", "", "yuv420p"));
        assert!(web("vp9", "", "yuva420p"));
        assert!(!web("mpeg2video", "Main", "yuv420p"));
        // Nothing known but the codec: not held against it.
        assert!(is_web_video("hevc", None, None, None));
        // The probe applies it.
        let mut json: Value = serde_json::from_slice(&sample_json()).unwrap();
        json["streams"][0]["profile"] = "Rext".into();
        json["streams"][0]["pix_fmt"] = "yuv422p10le".into();
        let p = parse_probe(json.to_string().as_bytes(), Path::new("m.mkv")).unwrap();
        assert!(!p.video.unwrap().web_playable);
    }

    #[test]
    fn delayed_tracks_keep_their_delay_in_the_sidecar() {
        let mut json: Value = serde_json::from_slice(&sample_json()).unwrap();
        json["format"]["start_time"] = "0.000000".into();
        json["streams"][1]["start_time"] = "0.250000".into();
        json["streams"][2]["start_time"] = "-0.010000".into();
        let p = parse_probe(json.to_string().as_bytes(), Path::new("m.mkv")).unwrap();
        assert_eq!(p.start, Some(0.0));
        assert_eq!(p.audio[0].start, Some(0.25));
        // 0.25 s of silence first, counted in samples, then timestamps from 0.
        let plan = sound_plan(&p, Path::new("m.mkv"), 1).unwrap();
        assert_eq!(plan.codec_args[..2], ["-filter:a", "adelay=delays=12000S:all=1,asetpts=N/SR/TB"]);
        assert_eq!(plan.duration, Some(7200.75));
        // A track that starts before the file's zero point loses that bit.
        let plan = sound_plan(&p, Path::new("m.mkv"), 2).unwrap();
        assert_eq!(plan.codec_args[1], "channelmap=channel_layout=5.1,atrim=start_sample=480,asetpts=N/SR/TB");
        // No start time: nothing added.
        assert!(!sound_plan(&p, Path::new("m.mkv"), 4).unwrap().codec_args.iter().any(|a| a.contains("adelay")));
        assert_eq!(lead_in_filters(0.0001, Some(48_000)), Vec::<String>::new());
        assert_eq!(lead_in_filters(0.5, None), ["adelay=delays=500.000:all=1", "asetpts=N/SR/TB"]);
        // The zero point is the file's start: a stream starting with it has no delay.
        let a = AudioTrack { start: Some(1.4), ..Default::default() };
        assert_eq!(lead_in(&a, Some(1.4)), 0.0);
        assert!((lead_in(&a, Some(1.2)) - 0.2).abs() < 1e-9);
        assert!(matches!(sound_plan(&p, Path::new("m.mkv"), 0), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn lossless_tracks_get_a_pcm_plan_with_their_channels_as_they_are() {
        let mut json: Value = serde_json::from_slice(&sample_json()).unwrap();
        json["format"]["start_time"] = "0.000000".into();
        json["streams"][1]["start_time"] = "0.250000".into();
        json["streams"][3]["sample_rate"] = "96000".into();
        json["streams"][3]["channels"] = 7.into();
        json["streams"][3]["channel_layout"] = "6.1".into();
        json["streams"][3]["start_time"] = "-0.010000".into();
        let p = parse_probe(json.to_string().as_bytes(), Path::new("m.mkv")).unwrap();
        // TrueHD 7.1, 24 bits, delayed by a quarter second: its length counts from the file's start.
        let plan = sound_plan(&p, Path::new("m.mkv"), 1).unwrap();
        let pcm = plan.pcm.clone().unwrap();
        assert_eq!(pcm, PcmPlan { rate: 48_000, channels: 8, bits: 24, mask: 0x63F, lead: 0.25, frames: 345_636_000 });
        assert_eq!((pcm.frame_bytes(), pcm.lead_frames()), (24, 12_000));
        // From the start the delay is written in as silence; no remix, no chapters, raw samples.
        let args = |plan: &SoundPlan, start: u64| -> Vec<String> { pcm_args(plan, start).unwrap().iter().map(|a| a.to_string_lossy().into_owned()).collect() };
        assert_eq!(
            args(&plan, 0),
            ["-i", "m.mkv", "-map", "0:1", "-map_chapters", "-1", "-filter:a", "adelay=delays=12000S:all=1,asetpts=N/SR/TB", "-c:a", "pcm_s24le", "-f", "s24le", "pipe:1"]
        );
        // From a later frame: a seek on the file's timeline, where the delay already is.
        assert_eq!(args(&plan, 172_800_000), ["-ss", "3600.000000", "-i", "m.mkv", "-map", "0:1", "-map_chapters", "-1", "-c:a", "pcm_s24le", "-f", "s24le", "pipe:1"]);
        // DTS-HD MA 6.1 at 96 kHz that starts before the file's zero: its speakers in WAV's order.
        let plan = sound_plan(&p, Path::new("m.mkv"), 3).unwrap();
        let pcm = plan.pcm.clone().unwrap();
        assert_eq!((pcm.rate, pcm.channels, pcm.bits, pcm.mask, pcm.lead_frames()), (96_000, 7, 24, 0x70F, 0));
        assert_eq!(args(&plan, 0)[6..8], ["-filter:a", "atrim=start_sample=960,asetpts=N/SR/TB"]);
        // Lossy tracks are decoded into a file as before.
        assert_eq!(sound_plan(&p, Path::new("m.mkv"), 2).unwrap().pcm, None);
        assert_eq!(pcm_args(&sound_plan(&p, Path::new("m.mkv"), 2).unwrap(), 0), None);
        // 16-bit sound stays 16-bit; a layout WAV has no name for plays as the usual one, unmixed.
        let cd = AudioTrack { codec_name: "flac".into(), channels: 2, layout: Some("stereo".into()), sample_rate: Some(44_100), bits: 16, ..Default::default() };
        assert_eq!(pcm_plan(&cd, 0.0, Some(10.0)), Some(PcmPlan { rate: 44_100, channels: 2, bits: 16, mask: 0x3, lead: 0.0, frames: 441_000 }));
        assert_eq!(pcm_plan(&AudioTrack { layout: Some("downmix".into()), ..cd.clone() }, 0.0, Some(10.0)).unwrap().mask, 0);
        assert_eq!(pcm_plan(&AudioTrack { layout: None, ..cd.clone() }, 0.0, Some(10.0)).unwrap().mask, 0);
        // Without a rate or a length the WAV can't be laid out; more than 8 channels it can't hold.
        assert_eq!(pcm_plan(&AudioTrack { sample_rate: None, ..cd.clone() }, 0.0, Some(10.0)), None);
        assert_eq!(pcm_plan(&cd, 0.0, None), None);
        assert_eq!(pcm_plan(&AudioTrack { channels: 10, ..cd.clone() }, 0.0, Some(10.0)), None);
        assert_eq!(pcm_plan(&AudioTrack { codec_name: "ac3".into(), ..cd }, 0.0, Some(10.0)), None);
        // Every mask has as many speakers as the layout has channels, in FFmpeg's order.
        for (name, channels, mask) in [("5.1(side)", 6, 0x60F), ("5.1", 6, 0x3F), ("7.1", 8, 0x63F), ("6.1", 7, 0x70F), ("6.1(back)", 7, 0x13F), ("7.1(wide)", 8, 0xFF), ("5.1.2", 8, 0x560F), ("mono", 1, 0x4)] {
            assert_eq!(wav_mask(Some(name), channels), mask, "{name}");
        }
        assert_eq!(wav_mask(Some("7.1"), 6), 0);
    }

    #[test]
    fn subtitle_reads_take_every_text_track_at_once() {
        let p = parse_probe(&sample_json(), Path::new("m.mkv")).unwrap();
        assert_eq!(text_subtitle_streams(&p, 6).unwrap(), vec![6]);
        assert!(matches!(text_subtitle_streams(&p, 5), Err(MediaError::Unsupported(_))));
        let args: Vec<String> = subtitle_args(Path::new("C:\\m.mkv"), &[2, 6], Path::new("C:\\t")).iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args.join(" "), "-i C:\\m.mkv -map 0:2 -c:s webvtt -f webvtt C:\\t\\2.vtt -map 0:6 -c:s webvtt -f webvtt C:\\t\\6.vtt");
    }
}

/// Tests against the real ffmpeg: fixtures are made at test time in temporary folders.
#[cfg(test)]
mod with_ffmpeg {
    use super::*;

    const SIX: &str = "sin(440*2*PI*t)|sin(550*2*PI*t)|sin(660*2*PI*t)|sin(110*2*PI*t)|sin(770*2*PI*t)|sin(880*2*PI*t)";

    fn available() -> bool {
        let ok = tools().is_some();
        if !ok {
            eprintln!("skipped: ffmpeg not found");
        }
        ok
    }

    fn ffmpeg(args: &[&str]) {
        let out = command(&tools().unwrap().ffmpeg).args(["-nostdin", "-v", "error", "-y"]).args(args).output().unwrap();
        assert!(out.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn ffprobe(path: &Path) -> Value {
        let out = command(&tools().unwrap().ffprobe)
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    fn six(layout: &str) -> String {
        format!("aevalsrc=exprs={SIX}:c={layout}:s=48000:d=3")
    }

    fn eight() -> String {
        format!("aevalsrc=exprs={SIX}|sin(990*2*PI*t)|sin(330*2*PI*t):c=7.1:s=48000:d=3")
    }

    /// 3 s of H.264 with TrueHD 5.1, PCM 24-bit 7.1, DTS 5.1 and E-AC-3 5.1 tracks.
    fn surround(dir: &Path) -> PathBuf {
        let out = dir.join("surround.mkv");
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=3",
            "-f", "lavfi", "-i", &six("5.1(side)"),
            "-f", "lavfi", "-i", &eight(),
            "-map", "0", "-map", "1", "-map", "2", "-map", "1", "-map", "1",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            "-c:a:0", "truehd", "-c:a:1", "pcm_s24le", "-c:a:2", "dca", "-c:a:3", "eac3", "-strict", "-2",
            "-metadata:s:a:0", "language=eng", "-metadata:s:a:0", "title=Lossless", "-metadata:s:a:3", "language=dan",
            "-disposition:a:0", "default",
            s(&out),
        ]);
        out
    }

    /// HEVC Main 10 with HDR10 colours and mastering metadata, plus E-AC-3 5.1.
    fn hdr10(dir: &Path) -> PathBuf {
        let out = dir.join("hdr.mkv");
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=25:duration=2",
            "-f", "lavfi", "-i", &six("5.1(side)").replace("d=3", "d=2"),
            "-vf", "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=tv",
            "-c:v", "libx265", "-preset", "ultrafast",
            "-x265-params", "log-level=error:hdr10=1:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400",
            "-c:a", "eac3",
            s(&out),
        ]);
        out
    }

    fn stream<'a>(v: &'a Value, kind: &str) -> &'a Value {
        v["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == kind).unwrap()
    }

    fn duration(v: &Value) -> f64 {
        v["format"]["duration"].as_str().unwrap().parse().unwrap()
    }

    #[test]
    fn probes_surround_tracks() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let p = probe(&surround(dir.path())).unwrap();
        assert_eq!(p.container, "MKV");
        assert!((p.duration.unwrap() - 3.0).abs() < 0.1, "{:?}", p.duration);
        let v = p.video.as_ref().unwrap();
        assert_eq!((v.codec.as_str(), v.width, v.height, v.bit_depth, v.fps), ("H.264", 320, 240, Some(8), Some(25.0)));
        assert!(v.web_playable && v.hdr.is_none());
        let codecs: Vec<&str> = p.audio.iter().map(|a| a.codec.as_str()).collect();
        assert_eq!(codecs, ["TrueHD", "PCM", "DTS", "E-AC-3"]);
        let channels: Vec<u32> = p.audio.iter().map(|a| a.channels).collect();
        assert_eq!(channels, [6, 8, 6, 6]);
        assert_eq!(p.audio.iter().map(|a| a.index).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(p.audio.iter().map(|a| a.order).collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert_eq!(p.audio[0].layout.as_deref(), Some("5.1(side)"));
        assert_eq!(p.audio[3].layout.as_deref(), Some("5.1(side)"));
        assert_eq!(p.audio[0].language.as_deref(), Some("eng"));
        assert_eq!(p.audio[0].title.as_deref(), Some("Lossless"));
        assert_eq!(p.audio[3].language.as_deref(), Some("dan"));
        assert!(p.audio[0].is_default);
        assert_eq!(p.audio[2].profile.as_deref(), Some("DTS"));
        assert_eq!(p.audio[0].sample_rate, Some(48_000));
        // Plain E-AC-3 and TrueHD are not Atmos; only PCM plays in the webview.
        assert!(p.audio.iter().all(|a| !a.atmos));
        assert_eq!(p.audio.iter().map(|a| a.web_playable).collect::<Vec<_>>(), [false, true, false, false]);
        assert!(is_lossless(&p.audio[0]) && is_lossless(&p.audio[1]) && !is_lossless(&p.audio[2]) && !is_lossless(&p.audio[3]));
    }

    #[test]
    fn decodes_every_sound_track_keeping_channels() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = surround(dir.path());
        for (stream, ext, codec, channels) in [(1, "flac", "flac", 6), (2, "flac", "flac", 8), (3, "webm", "opus", 6), (4, "webm", "opus", 6)] {
            let plan = plan_sound(&src, stream).unwrap();
            assert_eq!(plan.ext, ext);
            let out = dir.path().join(format!("s{stream}.{ext}"));
            let seen = Mutex::new(Vec::new());
            decode_sound(&plan, &out, &AtomicBool::new(false), &|p| lock(&seen).push(p)).unwrap();
            assert_eq!(lock(&seen).last().copied(), Some(1.0));
            let info = ffprobe(&out);
            let a = stream_of(&info);
            assert_eq!(a["codec_name"], codec, "stream {stream}");
            assert_eq!(a["channels"], channels, "stream {stream}");
            assert!((duration(&info) - 3.0).abs() < 0.1, "stream {stream}: {}", duration(&info));
            if codec == "flac" {
                assert_eq!(a["bits_per_raw_sample"], "24", "stream {stream}");
            }
        }
        assert!(matches!(plan_sound(&src, 0), Err(MediaError::NotFound(_))));
    }

    fn stream_of(v: &Value) -> &Value {
        stream(v, "audio")
    }

    /// Sound track `stream` of `src` decoded whole, as 24-bit PCM.
    fn pcm_of(src: &Path, stream: u32, dir: &Path) -> Vec<u8> {
        let raw = dir.join(format!("reference-{stream}.raw"));
        ffmpeg(&["-i", s(src), "-map", &format!("0:{stream}"), "-c:a", "pcm_s24le", "-f", "s24le", s(&raw)]);
        std::fs::read(&raw).unwrap()
    }

    /// The whole WAV of a streamed track, read the way the player does: part after part.
    fn wav_of(session: &crate::sound_stream::Session) -> Vec<u8> {
        let mut out = Vec::new();
        while (out.len() as u64) < session.len() {
            match session.read(out.len() as u64, session.len() - 1) {
                Ok(part) => out.extend(part),
                Err(_) => panic!("the stream could not be read at byte {}", out.len()),
            }
        }
        out
    }

    fn wait_until_stored(session: &crate::sound_stream::Session) {
        let start = std::time::Instant::now();
        while !session.store().is_some_and(|s| s.is_complete()) {
            assert!(start.elapsed() < Duration::from_secs(60), "the track was not stored");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn sound_cache_decodes_with_ffmpeg() {
        if !available() {
            return;
        }
        use crate::sound_cache::Prepared;
        let dir = tempfile::tempdir().unwrap();
        let src = surround(dir.path());
        let cache = crate::sound_cache::SoundCache::new(dir.path().join("sound"));
        // A lossy track: decoded into a file first.
        let last = Mutex::new(0.0f32);
        assert_eq!(cache.prepare(&src, 4, &|f| *lock(&last) = f).unwrap(), Prepared::File);
        assert_eq!(*lock(&last), 1.0);
        let file = cache.file_for(&src, 4).unwrap().unwrap();
        assert_eq!(file.extension().unwrap(), "webm");
        let info = ffprobe(&file);
        assert_eq!((stream_of(&info)["codec_name"].as_str(), stream_of(&info)["channels"].as_u64()), (Some("opus"), Some(6)));
        // The lossless ones (TrueHD 5.1, PCM 7.1) play at once, as a WAV with every sample of a
        // whole decode in its place, while they are decoded and again from the store. Matroska
        // names no speakers for PCM: the WAV names none either, and the player takes 7.1.
        assert_eq!(probe(&src).unwrap().audio[1].layout, None);
        for (stream, channels, layout) in [(1u32, 6u64, Some("5.1(side)")), (2, 8, None)] {
            assert_eq!(cache.prepare(&src, stream, &|_| panic!("a stream is not waited for")).unwrap(), Prepared::Stream);
            assert_eq!(cache.file_for(&src, stream).unwrap(), None);
            let session = cache.session_for(&src, stream).unwrap().unwrap();
            let wav = wav_of(&session);
            let file = dir.path().join(format!("{stream}.wav"));
            std::fs::write(&file, &wav).unwrap();
            let info = ffprobe(&file);
            let a = stream_of(&info);
            assert_eq!((a["codec_name"].as_str(), a["channels"].as_u64(), a["channel_layout"].as_str()), (Some("pcm_s24le"), Some(channels), layout));
            assert_eq!((a["sample_rate"].as_str(), a["bits_per_sample"].as_u64()), (Some("48000"), Some(24)));
            let reference = pcm_of(&src, stream, dir.path());
            let data = &wav[68..];
            assert!(reference.len() > 2 * 48_000 * channels as usize * 3 && data.len() >= reference.len(), "{} of {}", data.len(), reference.len());
            assert!(data[..reference.len()] == reference[..], "stream {stream}");
            // The film is a little longer than the track: silence.
            assert!(data[reference.len()..].iter().all(|b| *b == 0));
            wait_until_stored(&session);
            assert!(wav_of(&session) == wav, "stream {stream} from the store");
            assert!(cache.store_for(&src, stream).unwrap().is_file());
        }
        cache.cancel(&src);
    }

    #[test]
    fn a_wav_header_past_four_gigabytes_is_read_as_what_it_is() {
        if !available() {
            return;
        }
        // Two hours of 24-bit 7.1 are 8.3 GB: the header (RF64) and the track's first second.
        let dir = tempfile::tempdir().unwrap();
        let wide = crate::sound_stream::Format { rate: 48_000, channels: 8, bits: 24, mask: 0x63F };
        let mut bytes = crate::sound_stream::wav_header(&wide, 7200 * 48_000);
        bytes.resize(bytes.len() + 48_000 * 24, 0);
        let file = dir.path().join("long.wav");
        std::fs::write(&file, &bytes).unwrap();
        let info = ffprobe(&file);
        let a = stream_of(&info);
        assert_eq!((a["codec_name"].as_str(), a["channels"].as_u64(), a["channel_layout"].as_str()), (Some("pcm_s24le"), Some(8), Some("7.1")));
        assert_eq!((a["sample_rate"].as_str(), a["bits_per_sample"].as_u64(), a["duration_ts"].as_u64()), (Some("48000"), Some(24), Some(7200 * 48_000)));
    }

    #[test]
    fn a_seek_into_lossless_sound_is_within_a_millisecond_and_a_stopped_store_goes_on_exactly() {
        if !available() {
            return;
        }
        use crate::sound_stream::{find_lag, Format};
        let dir = tempfile::tempdir().unwrap();
        let src = surround(dir.path());
        let reference = pcm_of(&src, 1, dir.path());
        let cache = crate::sound_cache::SoundCache::new(dir.path().join("sound"));
        let plan = plan_sound(&src, 1).unwrap();
        let pcm = plan.pcm.clone().unwrap();
        let format = Format::of(&pcm);
        let frame = format.frame_bytes();
        // A request nobody prepared plays without a store: every seek is a decode from there.
        let session = cache.session_for(&src, 1).unwrap().unwrap();
        for at in [72_000u64, 96_000, 120_001] {
            let start = 68 + at * frame as u64;
            let got = match session.read(start, start + 4096 * frame as u64 - 1) {
                Ok(bytes) => bytes,
                Err(_) => panic!("no sound at frame {at}"),
            };
            assert!(got.len() >= 1024 * frame, "{}", got.len());
            // Where in the whole decode these samples are: Matroska's timestamps are whole
            // milliseconds, so ffmpeg's cut is up to one off.
            let lag = find_lag(&got[..1024 * frame], &reference, at as usize, 144, frame);
            eprintln!("seek to frame {at}: {lag:?} frames from a whole decode");
            assert!(lag.is_some_and(|l| l.abs() <= 48), "{lag:?}");
        }
        cache.cancel(&src);
        // A store that was stopped after 20 blocks is gone on with by a decode that starts later,
        // lined up on the stored samples: the whole is a whole decode, sample for sample.
        std::fs::create_dir_all(dir.path().join("sound")).unwrap();
        let stored = crate::sound_stream::tests::store_prefix(&cache.store_for(&src, 1).unwrap(), &format, pcm.frames, &reference[..20 * 4096 * frame]);
        assert_eq!(stored, 20 * 4096);
        assert_eq!(cache.prepare(&src, 1, &|_| {}).unwrap(), crate::sound_cache::Prepared::Stream);
        let session = cache.session_for(&src, 1).unwrap().unwrap();
        wait_until_stored(&session);
        let wav = wav_of(&session);
        assert!(wav[68..][..reference.len()] == reference[..]);
        cache.cancel(&src);
    }

    #[test]
    fn a_delayed_lossless_track_keeps_its_delay_as_a_stream() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("late.mkv");
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=3",
            "-itsoffset", "0.25", "-f", "lavfi", "-i", &six("5.1(side)"),
            "-map", "0", "-map", "1", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            "-c:a:0", "truehd", "-strict", "-2",
            s(&src),
        ]);
        let plan = plan_sound(&src, 1).unwrap();
        let pcm = plan.pcm.clone().unwrap();
        assert_eq!(pcm.lead_frames(), 12_000);
        // What the sidecar file of earlier versions holds: the delay as silence, then the track.
        let flac = dir.path().join("sidecar.flac");
        decode_sound(&plan, &flac, &AtomicBool::new(false), &|_| {}).unwrap();
        let sidecar = pcm_of(&flac, 0, dir.path());
        assert!(sidecar[..12_000 * 18].iter().all(|b| *b == 0) && sidecar[12_000 * 18..12_100 * 18].iter().any(|b| *b != 0));
        let cache = crate::sound_cache::SoundCache::new(dir.path().join("sound"));
        cache.prepare(&src, 1, &|_| {}).unwrap();
        let session = cache.session_for(&src, 1).unwrap().unwrap();
        let wav = wav_of(&session);
        assert!(wav.len() - 68 >= sidecar.len());
        assert!(wav[68..][..sidecar.len()] == sidecar[..]);
        cache.cancel(&src);
        // Without a store too: a seek into the silence, and one past it.
        let session = cache.session_for(&src, 1).unwrap().unwrap();
        std::fs::remove_file(cache.store_for(&src, 1).unwrap()).unwrap();
        cache.cancel(&src);
        drop(session);
        let session = cache.session_for(&src, 1).unwrap().unwrap();
        assert!(session.store().is_none());
        let part = |at: usize| match session.read(68 + at as u64 * 18, 68 + (at as u64 + 1000) * 18 - 1) {
            Ok(bytes) => bytes,
            Err(_) => panic!("no sound at frame {at}"),
        };
        let early = part(6_000);
        assert!(early[..] == sidecar[6_000 * 18..][..early.len()]);
        let late = part(100_000);
        let lag = crate::sound_stream::find_lag(&late[..500 * 18], &sidecar, 100_000, 144, 18);
        assert!(lag.is_some_and(|l| l.abs() <= 48), "{lag:?}");
        cache.cancel(&src);
    }

    /// How long a lossless track of a real film takes to play. Not a check; run it by hand:
    /// `LUMEN_SOUND_FILE=<film> [LUMEN_SOUND_STREAM=1] [LUMEN_SOUND_BEFORE=1] cargo test --release --lib
    /// measures_a_film -- --ignored --nocapture`. Decodes to memory and a temporary folder only.
    #[test]
    #[ignore]
    fn measures_a_film() {
        let Some(film) = std::env::var_os("LUMEN_SOUND_FILE").map(PathBuf::from) else {
            eprintln!("skipped: set LUMEN_SOUND_FILE");
            return;
        };
        let stream: u32 = std::env::var("LUMEN_SOUND_STREAM").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let dir = tempfile::tempdir().unwrap();
        let cache = crate::sound_cache::SoundCache::new(dir.path().join("sound"));
        let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1000.0;
        let opened = std::time::Instant::now();
        cache.prepare(&film, stream, &|_| {}).unwrap();
        let session = cache.session_for(&film, stream).unwrap().unwrap();
        let prepared = ms(opened);
        let pcm = plan_sound(&film, stream).unwrap().pcm.unwrap();
        let (frame_bytes, total) = (pcm.frame_bytes() as u64, pcm.frames);
        // The WAV's header: 68 bytes, or 104 past 4 GB.
        let head = session.len() - total * frame_bytes;
        // The player's request at a moment: from the 32 KB boundary before it, to the end.
        let ask = |session: &crate::sound_stream::Session, frame: u64, frame_bytes: u64| -> Vec<u8> {
            let at = (head + frame * frame_bytes) / 32_768 * 32_768;
            match session.read(at, session.len() - 1) {
                Ok(bytes) => bytes,
                Err(_) => panic!("no sound at frame {frame}"),
            }
        };
        eprintln!("{} ch, {} bit, {} Hz, {:.1} min, WAV of {:.2} GB", pcm.channels, pcm.bits, pcm.rate, total as f64 / pcm.rate as f64 / 60.0, session.len() as f64 / 1e9);
        let first = ask(&session, 0, frame_bytes);
        eprintln!("open: prepared after {prepared:.0} ms, first sound ({} KB) after {:.0} ms", first.len() / 1024, ms(opened));
        // Seeks while the store is being filled: each is a decoder started at that moment.
        let mut seeks = Vec::new();
        for percent in [50u64, 95, 25, 75, 10, 99] {
            let frame = total * percent / 100;
            let start = std::time::Instant::now();
            let got = ask(&session, frame, frame_bytes);
            let stored = session.store().map_or(0, |s| s.frames());
            eprintln!("seek to {percent} % ({} KB answered) after {:.0} ms; {:.0} % stored by then", got.len() / 1024, ms(start), stored as f64 * 100.0 / total as f64);
            if frame >= stored {
                seeks.push(((head + frame * frame_bytes) / 32_768 * 32_768 - head, got));
            }
        }
        while !session.store().is_some_and(|s| s.is_complete()) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let store = cache.store_for(&film, stream).unwrap();
        eprintln!("stored whole after {:.1} s: {:.2} GB", opened.elapsed().as_secs_f64(), std::fs::metadata(&store).unwrap().len() as f64 / 1e9);
        // The store's first half minute is what ffmpeg decodes, sample for sample.
        let raw = dir.path().join("start.raw");
        let (codec, format) = if pcm.bits == 24 { ("pcm_s24le", "s24le") } else { ("pcm_s16le", "s16le") };
        ffmpeg(&["-i", s(&film), "-map", &format!("0:{stream}"), "-t", "30", "-c:a", codec, "-f", format, s(&raw)]);
        let reference = std::fs::read(&raw).unwrap();
        let mut start = Vec::new();
        let lead = (pcm.lead_frames() * frame_bytes) as usize;
        session.store().unwrap().read(lead as u64, reference.len() - lead, &mut start).unwrap();
        eprintln!("the first 30 s of the store {} a plain decode", if start[..] == reference[..reference.len() - lead] { "equal" } else { "DIFFER FROM" });
        // How far each seek's samples were from where a whole decode (the store) has them.
        let reach = 240;
        for (at, got) in &seeks {
            let first_frame = at.div_ceil(frame_bytes);
            let skip = (first_frame * frame_bytes - at) as usize;
            let n = 2048 * frame_bytes as usize;
            let mut around = Vec::new();
            session.store().unwrap().read((first_frame - reach) * frame_bytes, n + 2 * reach as usize * frame_bytes as usize, &mut around).unwrap();
            let lag = crate::sound_stream::find_lag(&got[skip..skip + n], &around, reach as usize, reach as usize, frame_bytes as usize);
            eprintln!("seek at frame {first_frame}: {} from a whole decode", lag.map_or("not found within 5 ms".to_string(), |l| format!("{l} frames ({:.2} ms)", l as f64 * 1000.0 / pcm.rate as f64)));
        }
        for percent in [0u64, 50, 95] {
            let start = std::time::Instant::now();
            ask(&session, total * percent / 100, frame_bytes);
            eprintln!("from the store, {percent} %: {:.0} ms", ms(start));
        }
        // The next time the film is opened.
        cache.cancel(&film);
        drop(session);
        let opened = std::time::Instant::now();
        cache.prepare(&film, stream, &|_| {}).unwrap();
        let session = cache.session_for(&film, stream).unwrap().unwrap();
        ask(&session, 0, frame_bytes);
        eprintln!("opened again: first sound after {:.0} ms", ms(opened));
        let start = std::time::Instant::now();
        ask(&session, total / 2, frame_bytes);
        eprintln!("opened again: seek to 50 % after {:.0} ms", ms(start));
        cache.cancel(&film);
        drop(session);
        if std::env::var_os("LUMEN_SOUND_BEFORE").is_some() {
            // What earlier versions did before the first sound: the whole track into a FLAC file.
            let plan = plan_sound(&film, stream).unwrap();
            let start = std::time::Instant::now();
            let flac = dir.path().join("before.flac");
            decode_sound(&plan, &flac, &AtomicBool::new(false), &|_| {}).unwrap();
            eprintln!("before: first sound after {:.1} s (the whole track as FLAC, {:.2} GB)", start.elapsed().as_secs_f64(), std::fs::metadata(&flac).unwrap().len() as f64 / 1e9);
        }
    }

    /// Serves a lossless track of a real film as the `sound` route does, over HTTP on 127.0.0.1,
    /// so that a browser engine's reading of it can be watched (muted). Not a check; by hand:
    /// `LUMEN_SOUND_FILE=<film> LUMEN_SOUND_PORT=<port> [LUMEN_SOUND_STREAM=1] [LUMEN_SOUND_SECONDS=60]
    /// cargo test --release --lib serves_a_film -- --ignored --nocapture`, then open
    /// `http://127.0.0.1:<port>/sound` in an audio element.
    #[test]
    #[ignore]
    fn serves_a_film() {
        use std::io::Write;
        let (Some(film), Some(port)) = (std::env::var_os("LUMEN_SOUND_FILE").map(PathBuf::from), std::env::var("LUMEN_SOUND_PORT").ok().and_then(|v| v.parse::<u16>().ok())) else {
            eprintln!("skipped: set LUMEN_SOUND_FILE and LUMEN_SOUND_PORT");
            return;
        };
        let stream: u32 = std::env::var("LUMEN_SOUND_STREAM").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let seconds: u64 = std::env::var("LUMEN_SOUND_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        let dir = tempfile::tempdir().unwrap();
        let cache = crate::sound_cache::SoundCache::new(dir.path().join("sound"));
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let started = std::time::Instant::now();
        // The player asks for the track, then for its sound: here the first request does both.
        let prepared = std::sync::Once::new();
        eprintln!("serving for {seconds} s");
        let answer = |mut socket: std::net::TcpStream| {
            socket.set_nonblocking(false).unwrap();
            // A browser keeps its connections open: look at the clock while waiting for a request.
            socket.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
            let over = || started.elapsed() >= Duration::from_secs(seconds);
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            loop {
                let mut request = tauri::http::Request::builder().uri("http://media.localhost/sound");
                let mut lines = 0;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => return,
                        Ok(_) => {}
                        Err(_) if line.is_empty() && lines == 0 && !over() => continue,
                        Err(_) => return,
                    }
                    lines += 1;
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(": ").filter(|_| lines > 1) {
                        if name.eq_ignore_ascii_case("range") || name.eq_ignore_ascii_case("origin") {
                            request = request.header(name, value);
                        }
                    }
                }
                let request = request.body(Vec::new()).unwrap();
                let asked = std::time::Instant::now();
                prepared.call_once(|| _ = cache.prepare(&film, stream, &|_| {}).unwrap());
                let response = crate::sound_stream::respond(&request, &cache, &film, stream);
                let range = request.headers().get("range").and_then(|v| v.to_str().ok()).unwrap_or("-");
                eprintln!("{:8.0} ms  {range:<28} {} with {} KB after {:.0} ms", started.elapsed().as_secs_f64() * 1000.0, response.status().as_u16(), response.body().len() / 1024, asked.elapsed().as_secs_f64() * 1000.0);
                let mut head = format!("HTTP/1.1 {} OK
Content-Length: {}
", response.status().as_u16(), response.body().len());
                for (name, value) in response.headers() {
                    head += &format!("{name}: {}
", value.to_str().unwrap());
                }
                if socket.write_all(format!("{head}
").as_bytes()).and_then(|()| socket.write_all(response.body())).is_err() {
                    return;
                }
            }
        };
        std::thread::scope(|scope| {
            while started.elapsed() < Duration::from_secs(seconds) {
                match listener.accept() {
                    Ok((socket, _)) => _ = scope.spawn(|| answer(socket)),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(e) => panic!("{e}"),
                }
            }
        });
        cache.cancel(&film);
    }

    #[test]
    fn probes_subtitles_and_chapters_and_extracts_webvtt() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let en = dir.path().join("en.srt");
        let da = dir.path().join("da.srt");
        let meta = dir.path().join("meta.txt");
        std::fs::write(&en, "1\n00:00:00,500 --> 00:00:01,500\nHello there\n\n2\n00:00:02,000 --> 00:00:02,800\nSecond line\n").unwrap();
        std::fs::write(&da, "1\n00:00:00,500 --> 00:00:01,500\nHej med dig\n").unwrap();
        std::fs::write(
            &meta,
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=Opening\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=3000\ntitle=Ending\n",
        )
        .unwrap();
        let out = dir.path().join("subs.mkv");
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=3", "-i", s(&en), "-i", s(&da), "-i", s(&meta),
            "-map", "0", "-map", "1", "-map", "2", "-map_metadata", "3", "-map_chapters", "3",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:s", "srt",
            "-metadata:s:s:0", "language=eng", "-metadata:s:s:1", "language=dan", "-metadata:s:s:1", "title=Danish",
            "-disposition:s:0", "default", "-disposition:s:1", "forced",
            s(&out),
        ]);
        let p = probe(&out).unwrap();
        assert_eq!(p.subtitles.len(), 2);
        let (a, b) = (&p.subtitles[0], &p.subtitles[1]);
        assert_eq!((a.index, a.order, a.codec.as_str(), a.language.as_deref(), a.is_default, a.text), (1, 0, "SRT", Some("eng"), true, true));
        assert_eq!((b.index, b.order, b.language.as_deref(), b.title.as_deref(), b.forced), (2, 1, Some("dan"), Some("Danish"), true));
        assert_eq!(p.chapters.len(), 2);
        assert_eq!(p.chapters[0], Chapter { start: 0.0, end: 1.5, title: Some("Opening".into()) });
        assert_eq!(p.chapters[1], Chapter { start: 1.5, end: 3.0, title: Some("Ending".into()) });
        let store = crate::subtitle_store::SubtitleStore::new(dir.path().join("subtitle-temp"));
        let vtt = store.get(&out, 1, &|_| {}).unwrap();
        assert!(vtt.starts_with("WEBVTT"), "{vtt}");
        assert!(vtt.contains("Hello there") && vtt.contains("Second line"), "{vtt}");
        assert!(vtt.contains("00:00.500 --> 00:01.500"), "{vtt}");
        // The other track came with the same read; the second read of a track comes from memory.
        assert!(store.get(&out, 2, &|_| {}).unwrap().contains("Hej med dig"));
        assert_eq!(store.get(&out, 1, &|_| {}).unwrap(), vtt);
        assert!(matches!(store.get(&out, 0, &|_| {}), Err(MediaError::NotFound(_))));
        // The read's temporary files are gone.
        let left: Vec<_> = std::fs::read_dir(dir.path().join("subtitle-temp")).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// The probe's start time of the first audio stream of a file.
    fn audio_start(v: &Value) -> f64 {
        stream(v, "audio")["start_time"].as_str().unwrap().parse().unwrap()
    }

    #[test]
    fn a_delayed_sound_track_starts_late_in_its_sidecar_too() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("delayed.mkv");
        // The sound was muxed 0.5 s after the picture.
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc=size=160x120:rate=25:duration=3",
            "-itsoffset", "0.5", "-f", "lavfi", "-i", &six("5.1(side)"),
            "-map", "0", "-map", "1", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            "-c:a:0", "ac3",
            s(&src),
        ]);
        let p = probe(&src).unwrap();
        assert!((p.audio[0].start.unwrap() - 0.5).abs() < 0.05, "{:?}", p.audio[0].start);
        for (ext, codec) in [("webm", "ac3"), ("flac", "pcm_s24le")] {
            let src = if codec == "ac3" {
                src.clone()
            } else {
                let lossless = dir.path().join("delayed-pcm.mkv");
                ffmpeg(&["-i", s(&src), "-map", "0", "-c:v", "copy", "-c:a", "pcm_s24le", s(&lossless)]);
                lossless
            };
            let plan = plan_sound(&src, 1).unwrap();
            assert_eq!(plan.ext, ext);
            let out = dir.path().join(format!("delayed.{ext}"));
            decode_sound(&plan, &out, &AtomicBool::new(false), &|_| {}).unwrap();
            let info = ffprobe(&out);
            // 0.5 s of silence, then the 3 s of sound; the sidecar's timestamps start at 0.
            assert!((duration(&info) - 3.5).abs() < 0.1, "{ext}: {}", duration(&info));
            assert!(audio_start(&info).abs() < 0.05, "{ext}: {}", audio_start(&info));
            assert_eq!(stream_of(&info)["channels"], 6);
        }
    }

    #[test]
    fn h264_high_10_is_converted_not_copied() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("hi10p.mkv");
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc=size=160x120:rate=25:duration=1",
            "-f", "lavfi", "-i", &six("5.1(side)").replace("d=3", "d=1"),
            "-f", "lavfi", "-i", "sine=frequency=440:duration=1:sample_rate=48000",
            "-map", "0", "-map", "1", "-map", "2",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", "-c:a:0", "eac3", "-c:a:1", "aac",
            "-disposition:a:1", "default", "-disposition:a:0", "0",
            s(&src),
        ]);
        let p = probe(&src).unwrap();
        let v = p.video.as_ref().unwrap();
        assert_eq!((v.codec.as_str(), v.profile.as_deref(), v.bit_depth), ("H.264", Some("High 10"), Some(10)));
        assert!(!v.web_playable);
        let out = dir.path().join("hi10p.mp4");
        to_playable_mp4(&src, &out, &AtomicBool::new(false), &|_| {}).unwrap();
        let info = ffprobe(&out);
        let ov = stream(&info, "video");
        assert_eq!(ov["codec_name"], "hevc");
        assert_eq!(ov["pix_fmt"], "yuv420p10le");
        // Both sound tracks are in the copy, in order, and the default stays the default.
        let audio: Vec<&Value> = info["streams"].as_array().unwrap().iter().filter(|s| s["codec_type"] == "audio").collect();
        assert_eq!(audio.len(), 2);
        assert_eq!((audio[0]["codec_name"].as_str(), audio[0]["channels"].as_u64()), (Some("opus"), Some(6)));
        assert_eq!(audio[1]["codec_name"], "aac");
        assert_eq!((audio[0]["disposition"]["default"].as_i64(), audio[1]["disposition"]["default"].as_i64()), (Some(0), Some(1)));
    }

    #[test]
    fn probes_hdr10_and_remuxes_without_touching_the_picture() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = hdr10(dir.path());
        let p = probe(&src).unwrap();
        let v = p.video.as_ref().unwrap();
        assert_eq!((v.codec.as_str(), v.profile.as_deref(), v.bit_depth, v.hdr.as_deref()), ("HEVC", Some("Main 10"), Some(10), Some("HDR10")));
        assert!(v.web_playable);
        assert!((v.display_aspect.unwrap() - 4.0 / 3.0).abs() < 0.001);
        let out = dir.path().join("hdr.mp4");
        to_playable_mp4(&src, &out, &AtomicBool::new(false), &|_| {}).unwrap();
        let info = ffprobe(&out);
        let ov = stream(&info, "video");
        assert_eq!(ov["codec_name"], "hevc");
        assert_eq!(ov["codec_tag_string"], "hvc1");
        assert_eq!(ov["pix_fmt"], "yuv420p10le");
        assert_eq!(ov["color_transfer"], "smpte2084");
        assert_eq!(ov["color_primaries"], "bt2020");
        let oa = stream(&info, "audio");
        assert_eq!(oa["codec_name"], "opus");
        assert_eq!(oa["channels"], 6);
        assert!((duration(&info) - 2.0).abs() < 0.1);
        // The picture is copied bit for bit: same packets, same size.
        let packets = |path: &Path| {
            let out = command(&tools().unwrap().ffprobe)
                .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=size", "-of", "csv=p=0"])
                .arg(path)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().parse::<u64>().unwrap()).sum::<u64>()
        };
        assert_eq!(packets(&src), packets(&out));
    }

    #[test]
    fn encodes_unplayable_video_keeping_ten_bit_and_colours() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("ffv1.mkv");
        ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=25:duration=1",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=1:sample_rate=48000",
            "-vf", "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=tv",
            "-c:v", "ffv1", "-c:a", "pcm_s24le",
            s(&src),
        ]);
        let p = probe(&src).unwrap();
        assert!(!p.video.as_ref().unwrap().web_playable);
        let out = dir.path().join("ffv1.mp4");
        let last = Mutex::new(0.0f32);
        to_playable_mp4(&src, &out, &AtomicBool::new(false), &|f| *lock(&last) = f).unwrap();
        assert_eq!(*lock(&last), 1.0);
        let info = ffprobe(&out);
        let ov = stream(&info, "video");
        assert_eq!(ov["codec_name"], "hevc");
        assert_eq!(ov["pix_fmt"], "yuv420p10le");
        assert_eq!(ov["color_transfer"], "smpte2084");
        assert_eq!(ov["codec_tag_string"], "hvc1");
        // Lossless 24-bit PCM stays lossless and 24-bit.
        let oa = stream(&info, "audio");
        assert_eq!(oa["codec_name"], "flac");
        assert_eq!(oa["bits_per_raw_sample"], "24");
    }

    #[test]
    fn cancel_kills_ffmpeg_and_failures_report_the_reason() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("slow.flac");
        let args: Vec<OsString> = ["-re", "-f", "lavfi", "-i", "sine=duration=60", "-c:a", "flac", "-f", "flac", s(&out)].iter().map(OsString::from).collect();
        let cancel = AtomicBool::new(false);
        let started = std::time::Instant::now();
        let r = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                cancel.store(true, Ordering::Relaxed);
            });
            run_ffmpeg(&args, Some(60.0), &cancel, &|_| {})
        });
        assert!(matches!(r, Err(TranscodeError::Cancelled)), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        let bad: Vec<OsString> = ["-i", s(&dir.path().join("missing.mkv")), "-f", "null", "-"].iter().map(OsString::from).collect();
        match run_ffmpeg(&bad, None, &AtomicBool::new(false), &|_| {}) {
            Err(TranscodeError::Failed(MediaError::Decode(m))) => assert!(m.contains("missing.mkv"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(probe(&dir.path().join("missing.mkv")), Err(MediaError::NotFound(_))));
        let junk = dir.path().join("junk.mkv");
        std::fs::write(&junk, b"not a video").unwrap();
        assert!(matches!(probe(&junk), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn hdr_preview_frames_are_tone_mapped_and_sdr_ones_are_ffmpegs_own() {
        use crate::tonemap::fixtures::{bars, clips, distance, BARS};
        use crate::tonemap::{Hdr, Primaries, Transfer};
        let dir = tempfile::tempdir().unwrap();
        let Some(clips) = clips(dir.path()) else { return };
        let picture = |jpeg: &[u8]| image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap().to_rgba8();
        // What `frame_jpeg` ran before it knew about HDR.
        let plain = |path: &Path| {
            let mut args = os(&["-ss", "0.500", "-i"]);
            args.push(path.as_os_str().to_owned());
            args.extend(os(&["-map", "0:v:0", "-frames:v", "1", "-vf", "scale=240:-2", "-q:v", "4", "-f", "image2pipe", "-c:v", "mjpeg", "-"]));
            capture(&args, &|| false).unwrap()
        };
        // An SDR video's preview is byte for byte what ffmpeg gave before.
        assert_eq!(video_hdr(&clips.sdr), None);
        let sdr = frame_jpeg(&clips.sdr, 0.5, 240, &|| false).unwrap();
        assert_eq!(sdr, plain(&clips.sdr));
        let sdr = bars(&picture(&sdr));
        for (clip, transfer) in [(&clips.pq, Transfer::Pq), (&clips.hlg, Transfer::Hlg)] {
            assert_eq!(video_hdr(clip), Some(Hdr { transfer, primaries: Primaries::Bt2020 }));
            // Tone-mapped, the bars have the film's colours, as the SDR version's preview has;
            // as ffmpeg gives them they are far off (grey and washed out).
            let mapped = picture(&frame_jpeg(clip, 0.5, 240, &|| false).unwrap());
            assert_eq!(mapped.dimensions(), (240, 136));
            let (mapped, untouched) = (bars(&mapped), bars(&picture(&plain(clip))));
            assert!(distance(&mapped, &BARS) <= 8, "{transfer:?}: {mapped:?}");
            assert!(distance(&untouched, &BARS) >= 40, "{transfer:?}: {untouched:?}");
            // The SDR film's own preview is no yardstick finer than that: its JPEG holds BT.709
            // YCbCr, which JPEG readers take for BT.601 (greens up to 35 off).
            assert!(distance(&mapped, &sdr) < distance(&untouched, &sdr), "{transfer:?}: {mapped:?}, {untouched:?}, SDR {sdr:?}");
        }
        // Still stopped when it is no longer wanted.
        assert!(matches!(frame_jpeg(&clips.pq, 0.5, 240, &|| true), Err(TranscodeError::Cancelled)));
    }

    #[test]
    fn a_key_frame_preview_stops_at_the_key_frame() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // One key frame, at the start, which is black; white from second 4 on.
        let src = dir.path().join("fade.mp4");
        let args: Vec<OsString> = ["-f", "lavfi", "-i", "color=white:s=64x64:r=24:d=8,fade=in:0:96", "-c:v", "libx264", "-g", "250", "-sc_threshold", "0", "-pix_fmt", "yuv420p", s(&src)].iter().map(OsString::from).collect();
        run_ffmpeg(&args, Some(8.0), &AtomicBool::new(false), &|_| {}).unwrap();
        let level = |jpeg: Vec<u8>| image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap().to_luma8().get_pixel(16, 16)[0];
        assert!(level(key_frame_jpeg(&src, 7.0, 32, &|| false).unwrap()) < 40);
        assert!(level(frame_jpeg(&src, 7.0, 32, &|| false).unwrap()) > 200);
    }

    #[test]
    fn grabs_a_preview_frame_and_reports_status() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = hdr10(dir.path());
        let jpeg = frame_jpeg(&src, 1.0, 240, &|| false).unwrap();
        let img = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((img.width(), img.height()), (240, 180));
        // A frame that is no longer wanted stops ffmpeg.
        assert!(matches!(frame_jpeg(&src, 1.0, 240, &|| true), Err(TranscodeError::Cancelled)));
        assert!(matches!(frame_jpeg(&dir.path().join("missing.mkv"), 1.0, 240, &|| false), Err(TranscodeError::Failed(_))));
        let st = status();
        assert!(st.available && st.path.is_some());
        assert!(st.version.is_some_and(|v| !v.is_empty()));
    }
}
