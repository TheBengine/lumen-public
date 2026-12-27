//! How a film gets to a television: the file as it is, or converted by ffmpeg while it plays.
//! The ways are tried in order until the television takes one.

use std::ffi::OsString;
use std::path::Path;

use crate::error::MediaError;
use crate::ffmpeg::{self, MediaProbe};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    Cast,
    Dlna,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// The file itself.
    Direct { mime: String },
    /// The picture as it is, in another wrapping and with sound the television knows.
    Copy { mime: String },
    /// H.264, at most 1920 wide.
    Encode { mime: String },
}

impl Way {
    pub fn mime(&self) -> &str {
        match self {
            Way::Direct { mime } | Way::Copy { mime } | Way::Encode { mime } => mime,
        }
    }
}

/// The names televisions use for a file type, the usual one first.
fn mimes(ext: &str) -> &'static [&'static str] {
    match ext {
        "mp4" | "m4v" => &["video/mp4"],
        "mkv" => &["video/x-matroska", "video/x-mkv", "video/matroska"],
        "webm" => &["video/webm"],
        "avi" | "divx" => &["video/x-msvideo", "video/avi", "video/divx"],
        "mov" => &["video/quicktime", "video/mp4"],
        "ts" | "m2ts" | "mts" => &["video/vnd.dlna.mpeg-tts", "video/mp2t", "video/mpeg"],
        "mpg" | "mpeg" | "vob" => &["video/mpeg"],
        "wmv" => &["video/x-ms-wmv"],
        _ => &[],
    }
}

/// The first of `names` the television says it plays. One that says nothing gets the usual name.
fn known(names: &[&str], sink: &[String]) -> Option<String> {
    if sink.is_empty() || sink.iter().any(|s| s == "*") {
        return names.first().map(|n| n.to_string());
    }
    names.iter().find(|n| sink.iter().any(|s| s.eq_ignore_ascii_case(n))).map(|n| n.to_string())
}

/// `probe` is `None` without ffmpeg, `audio` the wanted sound track's place among the sound
/// tracks, `sink` the file types a DLNA television says it plays.
pub fn ways(to: To, path: &Path, probe: Option<&MediaProbe>, audio: usize, sink: &[String]) -> Vec<Way> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let video = probe.and_then(|p| p.video.as_ref());
    let codec = video.map(|v| v.codec_name.as_str());
    let sound = probe.and_then(|p| p.audio.get(audio)).map(|a| a.codec_name.as_str());
    let plain_h264 = codec == Some("h264") && video.is_some_and(|v| v.bit_depth.unwrap_or(8) == 8 && !v.interlaced);
    let mut all = Vec::new();
    // Only the first sound track plays when the television gets the file itself.
    if audio == 0 {
        match to {
            To::Cast => {
                let fits = probe.is_none()
                    || ((plain_h264 || matches!(codec, Some("hevc" | "vp8" | "vp9" | "av1")))
                        && matches!(sound, None | Some("aac" | "mp3" | "opus" | "vorbis" | "flac")));
                if fits && matches!(ext.as_str(), "mp4" | "m4v" | "webm") {
                    all.extend(mimes(&ext).first().map(|m| Way::Direct { mime: m.to_string() }));
                }
            }
            To::Dlna => all.extend(known(mimes(&ext), sink).map(|mime| Way::Direct { mime })),
        }
    }
    if video.is_some() {
        let mime = match to {
            To::Cast => "video/mp4".to_string(),
            To::Dlna => known(mimes("ts"), sink).unwrap_or_else(|| "video/mpeg".into()),
        };
        if plain_h264 || (to == To::Cast && codec == Some("hevc")) {
            all.push(Way::Copy { mime: mime.clone() });
        }
        all.push(Way::Encode { mime });
    }
    all
}

fn has_zscale() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| {
        let out = ffmpeg::tools().map(|t| ffmpeg::command(&t.ffmpeg).args(["-hide_banner", "-filters"]).output());
        matches!(out, Some(Ok(o)) if String::from_utf8_lossy(&o.stdout).contains(" zscale "))
    })
}

/// ffmpeg's arguments for sending `path` from `from` seconds on to its standard output.
pub fn args(to: To, way: &Way, path: &Path, probe: &MediaProbe, audio: usize, from: f64) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut add = |list: &[&str]| a.extend(list.iter().map(OsString::from));
    let video = probe.video.as_ref();
    let encode = matches!(way, Way::Encode { .. });
    add(&["-v", "error", "-nostdin"]);
    if encode {
        add(&["-hwaccel", "auto"]);
    }
    if from > 0.0 {
        add(&["-ss", &format!("{from:.6}")]);
    }
    add(&["-i"]);
    a.push(path.into());
    let mut add = |list: &[&str]| a.extend(list.iter().map(OsString::from));
    add(&["-map", "0:v:0", "-map", &format!("0:a:{audio}?"), "-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1"]);
    if encode {
        let mut filters = Vec::new();
        if video.is_some_and(|v| v.interlaced) {
            filters.push("yadif");
        }
        filters.push("scale='min(1920,iw)':-2");
        if video.is_some_and(|v| v.hdr.is_some()) && has_zscale() {
            filters.push("zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=limited");
        }
        filters.push("format=yuv420p");
        add(&["-vf", &filters.join(","), "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-maxrate", "12M", "-bufsize", "24M", "-g", "60"]);
    } else {
        add(&["-c:v", "copy"]);
        if to == To::Cast && video.is_some_and(|v| v.codec_name == "hevc") {
            add(&["-tag:v", "hvc1"]);
        }
    }
    match to {
        To::Cast => add(&["-c:a", "aac", "-ac", "2", "-b:a", "192k", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "-f", "mp4", "-"]),
        // AC-3 keeps surround sound, and every television has it.
        To::Dlna => add(&["-c:a", "ac3", "-b:a", "448k", "-f", "mpegts", "-"]),
    }
    a
}

/// The key frame at or before `at`, where a copied picture has to begin: starting anywhere else,
/// the clock shown here and the subtitles would be off by up to several seconds.
pub fn key_frame(path: &Path, probe: &MediaProbe, at: f64) -> Result<f64, MediaError> {
    if at <= 0.0 {
        return Ok(0.0);
    }
    let start = probe.start.unwrap_or(0.0);
    let out = ffmpeg::command(&ffmpeg::require()?.ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0", "-read_intervals", &format!("{:.3}%+#1", at + start)])
        .arg(path)
        .output()
        .map_err(|e| MediaError::Io(format!("could not start ffprobe: {e}")))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let found = text.lines().find_map(|l| l.trim().trim_end_matches(',').parse::<f64>().ok());
    // A thousandth more, so that rounding does not land on the key frame before it.
    found.map(|t| (t - start).max(0.0) + 0.001).ok_or_else(|| MediaError::Decode(format!("no key frame before {at:.1} s: {}", ffmpeg::last_line(&String::from_utf8_lossy(&out.stderr)))))
}
