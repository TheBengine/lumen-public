//! Lossless trimming: the compressed H.264/HEVC video and AAC sound are copied into a new MP4
//! without decoding, so a cut takes seconds and loses nothing. The start lands on a key frame (the
//! first frame that can be shown without the frames before it). Sound whose volume changes, or
//! that an MP4 can't hold as it is, is encoded again next to the copied picture.
//! Windows Media Foundation only.
//! The source is only read. No Tauri dependency.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use crate::error::MediaError;
use crate::transcode::{audio_streams, can_copy_audio, copy_audio, find_streams, mf_text, MfSession, TranscodeError, ALL_STREAMS, ENDOFSTREAM};
use crate::video_edit::{
    add_audio, duration_of, failed, hide, hns, open_reader, shape_sample, timeline, ExportReport, FrameGrid, Pcm, SoundShape, SourceVideo, VideoEdit, AAC_BYTES,
    HNS_PER_SECOND,
};

/// A seek this far past a key frame still lands on it (times are rounded on the way from the UI).
const KEY_SLACK: i64 = 10_000; // 1 ms
/// Looking for a key frame reads at most this many compressed samples (nothing is decoded), and
/// for the next one no further than [`MAX_SCAN_S`] ahead: screen recordings and some cameras put
/// key frames many seconds apart.
const MAX_SCAN_SAMPLES: usize = 20_000;
const MAX_SCAN_S: f64 = 120.0;
/// Frames past the end are kept back at most this many deep (B-frame reordering is shallower).
const MAX_REORDER: usize = 16;

unsafe fn decode_time(sample: &IMFSample) -> Option<i64> {
    sample.GetUINT64(&MFSampleExtension_DecodeTimestamp).ok().map(|d| d as i64)
}

unsafe fn write_video(writer: &IMFSinkWriter, sink: u32, sample: &IMFSample, time: i64, dts: i64) -> Result<(), windows::core::Error> {
    sample.SetSampleTime(time)?;
    sample.SetUINT64(&MFSampleExtension_DecodeTimestamp, dts.max(0) as u64)?;
    writer.WriteSample(sink, sample)
}

/// Decode times for compressed video in decode order. Windows' MP4 reader leaves the decode time
/// out on some B-frames, and the MP4 writer then puts frames in the wrong order. A missing one is
/// the previous decode time plus that frame's length (decode times grow by one frame each).
#[derive(Debug, Default)]
pub(crate) struct DecodeTimes {
    last: Option<(i64, i64)>,
}

impl DecodeTimes {
    /// The decode time of the next frame: `given` if it has one, else from the previous frame.
    /// `pts` and `duration` are the frame's presentation time and length.
    pub(crate) fn next(&mut self, given: Option<i64>, pts: i64, duration: i64) -> i64 {
        let dts = match (given, self.last) {
            (Some(d), Some((ld, _))) => d.max(ld + 1),
            (Some(d), None) => d,
            (None, Some((ld, lduration))) => ld + lduration.max(1),
            (None, None) => pts,
        };
        self.last = Some((dts, duration));
        dts
    }
}

/// MP4-like containers whose compressed samples go into an MP4 as they are.
pub fn is_mp4_family(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["mp4", "m4v", "mov"].iter().any(|x| x.eq_ignore_ascii_case(e)))
}

unsafe fn is_key(sample: &IMFSample) -> bool {
    sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0
}

/// Which key frame [`keyframe`] looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyDirection {
    /// The key frame at or before the time (where a lossless cut starting there begins).
    AtOrBefore,
    /// The last key frame strictly before the time.
    Before,
    /// The first key frame strictly after the time.
    After,
}

/// The time (seconds on the editor's timeline, which starts at the first frame) of a key frame
/// near `seconds`. `None` when there is none in that direction.
pub fn keyframe(path: &Path, seconds: f64, dir: KeyDirection) -> Result<Option<f64>, MediaError> {
    let mf_error = |e: windows::core::Error| MediaError::Unsupported(format!("Windows can't read this video: {}", crate::transcode::mf_text(&e)));
    let _mf = MfSession::start().map_err(mf_error)?;
    unsafe {
        let t0 = timeline(path).t0;
        let reader = open_reader(path, false).map_err(mf_error)?;
        let (video, _) = find_streams(&reader);
        let video = video.ok_or_else(|| MediaError::Unsupported("the file has no video Windows can read".into()))?;
        reader.SetStreamSelection(ALL_STREAMS, false).map_err(mf_error)?;
        reader.SetStreamSelection(video, true).map_err(mf_error)?;
        let at = t0 + hns(seconds.max(0.0));
        let seek_to = match dir {
            KeyDirection::AtOrBefore | KeyDirection::After => at + KEY_SLACK,
            KeyDirection::Before => at - KEY_SLACK,
        };
        if seek_to <= t0 && dir == KeyDirection::Before {
            return Ok(None);
        }
        reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(seek_to.max(0))).map_err(mf_error)?;
        let seconds_of = |t: i64| (t - t0).max(0) as f64 / HNS_PER_SECOND;
        for _ in 0..MAX_SCAN_SAMPLES {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)).map_err(mf_error)?;
            if let Some(s) = sample {
                if is_key(&s) {
                    match dir {
                        KeyDirection::After if time <= at + KEY_SLACK => {}
                        _ => return Ok(Some(seconds_of(time))),
                    }
                }
            }
            if flags & ENDOFSTREAM != 0 || time > at + hns(MAX_SCAN_S) {
                break;
            }
        }
        Ok(None)
    }
}

/// What [`cut`] says when a cut-out piece has no key frame in it: the part after it would have to
/// start inside a group of pictures, which only re-encoding can do. Nothing has been written then.
pub(crate) const NEEDS_ENCODING: &str = "a cut-out piece is shorter than the distance between key frames";

/// One stretch of the source that is copied: from a key frame to `end` (`None`: to the end).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stretch {
    /// The key frame it starts on.
    pub key: i64,
    /// What its times move back by so that its decode times start at 0 (the key frame's decode
    /// time, which lies before its presentation time when frames are reordered).
    pub lead: i64,
    pub end: Option<i64>,
}

/// The stretches to copy for parts that start on the key frames `keys` (`(key, decode time)`, one
/// per part, in order) and end at `ends`. `None`: a part's key frame lies before the end of the
/// part before it, so what was cut out between them cannot be left out without re-encoding.
pub(crate) fn stretches(keys: &[(i64, i64)], ends: &[Option<i64>]) -> Option<Vec<Stretch>> {
    let mut out: Vec<Stretch> = Vec::new();
    for (&(key, dts), &end) in keys.iter().zip(ends) {
        if out.last().is_some_and(|prev| prev.end.is_none_or(|e| key < e)) {
            return None;
        }
        out.push(Stretch { key, lead: key - dts.min(key), end });
    }
    Some(out)
}

/// The key frame at or before `at` (`(time, decode time)`); `None` past the last frame. Only the
/// video stream may be selected.
unsafe fn key_at(reader: &IMFSourceReader, video: u32, at: i64) -> Result<Option<(i64, i64)>, windows::core::Error> {
    reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(at + KEY_SLACK))?;
    for _ in 0..MAX_SCAN_SAMPLES {
        let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
        reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
        if let Some(s) = sample.filter(|s| is_key(s)) {
            return Ok(Some((time, decode_time(&s).unwrap_or(time))));
        }
        if flags & ENDOFSTREAM != 0 {
            break;
        }
    }
    Ok(None)
}

/// One sound track of a cut.
struct Sound {
    stream: u32,
    sink: u32,
    /// Where its sound written so far ends, in the saved video's time.
    end: i64,
    /// Set when the track is decoded and encoded again (its volume changes, or it is not AAC).
    pcm: Option<Pcm>,
}

/// Copies the parts of `source` that `edit` keeps into an MP4 at `target`, one after the other.
/// Every part is copied from the key frame at or before its start. The first part is shown from
/// its exact start all the same: the frames before it are in the file, and the file's edit lists
/// say that it starts after them (see [`crate::mp4_edits`]). A later part is shown from its key
/// frame. Only trims, cut-out pieces, sound
/// changes and 90° rotations (written as the MP4's display rotation) are possible;
/// `edit.validate()` has checked that. Fails with [`NEEDS_ENCODING`], before anything is written,
/// when a cut-out piece has no key frame in it.
pub(crate) unsafe fn cut(
    source: &Path,
    target: &Path,
    edit: &VideoEdit,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<ExportReport, TranscodeError> {
    if !is_mp4_family(source) {
        return Err(failed("only MP4 and MOV videos can be cut without re-encoding"));
    }
    let line = timeline(source);
    let t0 = line.t0;
    let reader = open_reader(source, false)?;
    let (video, audio) = find_streams(&reader);
    let Some(video) = video else { return Err(failed("the file has no video Windows can read")) };
    let audio = audio.filter(|_| !edit.mute);
    let native = reader.GetNativeMediaType(video, 0)?;
    let src = SourceVideo::of(&native)?;
    // End marks sit on frame boundaries, as in a re-encode: an end is the end of the frame shown
    // just before the mark, and a frame whose time stamp is rounded a hair early still counts as
    // past it. So the same marks keep the same frames whichever way the video is saved.
    let fps = line.fps(src.fps);
    let grid = FrameGrid { t0, fps };
    let slack = if fps.is_finite() && fps > 0.0 { (HNS_PER_SECOND * 0.25 / fps) as i64 } else { 0 };
    let codec = native.GetGUID(&MF_MT_SUBTYPE)?;
    if codec != MFVideoFormat_H264 && codec != MFVideoFormat_HEVC {
        return Err(failed("only H.264 and HEVC videos can be cut without re-encoding"));
    }
    // The first sound track is always kept, and with it every other one that is AAC (a second
    // language, a commentary), in the file's order. A track is copied as it is, unless the sound's
    // volume changes or it is not AAC: then it is decoded and encoded again.
    let shaping = edit.shapes_sound();
    let audios: Vec<u32> = match audio {
        Some(first) => {
            let mut all: Vec<u32> = audio_streams(&reader).into_iter().filter(|&a| a == first || can_copy_audio(&reader, a)).collect();
            if !all.contains(&first) {
                all.insert(0, first);
            }
            all
        }
        None => Vec::new(),
    };
    reader.SetStreamSelection(ALL_STREAMS, false)?;
    reader.SetStreamSelection(video, true)?;

    let duration = duration_of(&reader);
    let parts = edit.parts();
    if duration.is_some_and(|d| parts.first().is_some_and(|p| hns(p.0) >= d)) {
        return Err(failed("the start is after the end of the video"));
    }
    // The key frame each part starts on (a part past the last frame has none and is left out).
    let (mut keys, mut ends) = (Vec::new(), Vec::new());
    for (start, end) in &parts {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscodeError::Cancelled);
        }
        let Some(key) = key_at(&reader, video, t0 + hns(*start))? else { break };
        keys.push(key);
        ends.push(end.map(|e| grid.end_of(t0 + hns(e))));
    }
    if keys.is_empty() {
        return Err(failed("there are no frames in that part of the video"));
    }
    let Some(plan) = stretches(&keys, &ends) else { return Err(failed(NEEDS_ENCODING)) };
    let writer = MFCreateSinkWriterFromURL(&HSTRING::from(target.as_os_str()), None, None)?;
    hide(target);
    reader.SetCurrentMediaType(video, None, &native)?;
    let video_type = MFCreateMediaType()?;
    native.CopyAllItems(&video_type)?;
    let rotation = (src.rotation + edit.recipe.rotate as u32) % 360;
    video_type.SetUINT32(&MF_MT_VIDEO_ROTATION, rotation)?;
    let video_sink = writer.AddStream(&video_type)?;
    writer.SetInputMediaType(video_sink, &video_type, None)?;
    let mut sounds: Vec<Sound> = Vec::new();
    for &a in &audios {
        reader.SetStreamSelection(a, true)?;
        let (sink, pcm) = if !shaping && can_copy_audio(&reader, a) {
            (copy_audio(&reader, &writer, a)?, None)
        } else {
            let (sink, pcm) = add_audio(&reader, &writer, a, 1.0, AAC_BYTES, false)
                .map_err(|e| failed(format!("this sound can't be converted ({}); remove the sound to save", mf_text(&e))))?;
            (sink, Some(pcm))
        };
        sounds.push(Sound { stream: a, sink, end: 0, pcm });
    }

    let source_end = duration.map(|d| d + t0);
    let length_of = |s: &Stretch| (s.end.or(source_end).unwrap_or(i64::MAX).saturating_sub(s.key)).max(1);
    let total = plan.iter().fold(0i64, |n, s| n.saturating_add(length_of(s))) as f64;
    // The first part's start mark, on its frame: what lies between its key frame and the mark is
    // copied but not shown. `shown_from` is that mark in the saved video's own time.
    let first_mark = grid.start_of(t0 + hns(parts[0].0)).max(plan[0].key);
    let shown_from = first_mark - plan[0].key + plan[0].lead;
    // Fades are placed on the saved video as it is shown: the stretches together, less what is
    // hidden before the first mark.
    let shown_total = (total - (first_mark - plan[0].key) as f64).max(1.0);
    let shape = shaping.then(|| SoundShape::of(edit, shown_total / HNS_PER_SECOND));
    // The first frame at or after the mark (its time in the source), once it has been read.
    let mut first_shown: Option<i64> = None;
    // Where the last stretch's end mark lies in the saved video. A frame after the mark is copied
    // when frames before it need it; the saved video ends at the mark, before that frame.
    let mut shown_to = 0i64;
    writer.BeginWriting()?;
    let mut frames = 0u64;
    // The end of the picture written so far, in the saved video's time (`None` before the first
    // stretch): the next stretch's key frame is shown there.
    let mut shown: Option<i64> = None;
    // The last decode time written, in the saved video's time: like each track's sound, it may
    // not go backwards where two stretches meet.
    let mut last_dts = -1i64;
    let mut done = 0i64;
    for (n, stretch) in plan.iter().enumerate() {
        let Stretch { key, lead, end } = *stretch;
        // The stretch's decode times start at `base` and its key frame is shown `lead` later (its
        // reorder delay, as at the start of the source): right where the picture before it ends,
        // and never before a decode time already written.
        let base = shown.map_or(0, |s| (s - lead).max(last_dts + 1));
        let shift = key - lead - base;
        reader.SetStreamSelection(video, true)?;
        for s in &sounds {
            reader.SetStreamSelection(s.stream, true)?;
        }
        reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(key))?;
        let mut video_open = true;
        let mut sound_open = vec![true; sounds.len()];
        // Whether a track has sound in this stretch yet: only its first sample is held against
        // the end of the stretch before.
        let mut joined = vec![false; sounds.len()];
        let mut times = DecodeTimes::default();
        let mut shown_end = shown.unwrap_or(0);
        // Frames shown after the end that come before the last frames shown before it (in decode
        // order): written only when such a frame follows, since it may need them.
        let mut after_end: Vec<(IMFSample, i64, i64)> = Vec::new();
        while video_open || sound_open.iter().any(|o| *o) {
            if cancel.load(Ordering::Relaxed) {
                return Err(TranscodeError::Cancelled);
            }
            let (mut index, mut flags, mut time, mut sample) = (0u32, 0u32, 0i64, None);
            reader.ReadSample(ALL_STREAMS, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            let is_video = index == video;
            let track = sounds.iter().position(|s| s.stream == index);
            let open = match track {
                Some(i) => &mut sound_open[i],
                None if is_video => &mut video_open,
                None => continue,
            };
            if flags & ENDOFSTREAM != 0 {
                *open = false;
            }
            if !*open {
                continue;
            }
            let Some(sample) = sample else { continue };
            if let Some(i) = track {
                let sound = &mut sounds[i];
                let at = time - shift;
                if end.is_some_and(|e| time >= e) {
                    *open = false;
                    reader.SetStreamSelection(index, false)?;
                } else if time >= key && (joined[i] || at >= sound.end) {
                    // (Sound that would start before the end of the stretch before is left out.)
                    joined[i] = true;
                    if let (Some(pcm), Some(shape)) = (sound.pcm, &shape) {
                        shape_sample(&sample, pcm, (at - shown_from) as f64 / HNS_PER_SECOND, shape)?;
                    }
                    sample.SetSampleTime(at)?;
                    writer.WriteSample(sound.sink, &sample)?;
                    sound.end = at + sample.GetSampleDuration().unwrap_or(0);
                }
                continue;
            }
            let sink = video_sink;
            let length = sample.GetSampleDuration().unwrap_or(0);
            let dts = times.next(decode_time(&sample), time, length);
            if end.is_some_and(|e| time + slack >= e) {
                if is_key(&sample) || after_end.len() >= MAX_REORDER {
                    *open = false;
                    reader.SetStreamSelection(index, false)?;
                } else {
                    after_end.push((sample, time, dts));
                }
                continue;
            }
            if time < key {
                continue; // leading frames that need the part before the cut
            }
            if n == 0 && time + slack >= first_mark {
                first_shown = Some(first_shown.map_or(time, |t| t.min(time)));
            }
            for (s, t, d) in after_end.drain(..).chain(std::iter::once((sample, time, dts))) {
                last_dts = (d - shift).max(last_dts + 1);
                write_video(&writer, sink, &s, t - shift, last_dts)?;
                shown_end = shown_end.max(t - shift + s.GetSampleDuration().unwrap_or(0));
            }
            frames += 1;
            progress(((done + time - key) as f64 / total).clamp(0.0, 1.0) as f32);
        }
        shown = Some(shown_end);
        shown_to = end.map_or(shown_end, |e| (e - shift).min(shown_end));
        done = done.saturating_add(length_of(stretch));
    }
    if frames == 0 {
        return Err(failed("there are no frames in that part of the video"));
    }
    writer.Finalize()?;
    drop(writer); // the file is closed before its start is written into it
    // Shown from the first part's exact start (and not from the key frame's reorder delay, which
    // would leave the first instant empty).
    let start = first_shown.map_or(shown_from, |t| t - plan[0].key + plan[0].lead);
    let length = shown_to - start;
    if start > 0 && length > 0 {
        match crate::mp4_edits::set_start(target, start, length) {
            Ok(true) => {}
            Ok(false) => eprintln!("lumen: {} is not laid out as expected, so it starts at its key frame", target.display()),
            Err(e) => return Err(failed(format!("the saved video's start could not be written ({e})"))),
        }
    }
    progress(1.0);
    Ok(ExportReport::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mp4_family_files_are_cut() {
        assert!(is_mp4_family(Path::new("a.MP4")));
        assert!(is_mp4_family(Path::new("c:/x/b.mov")));
        assert!(!is_mp4_family(Path::new("a.mkv")));
        assert!(!is_mp4_family(Path::new("noext")));
    }

    #[test]
    fn parts_become_stretches_from_their_key_frames() {
        // Two parts with a key frame in the gap between them: copied one after the other.
        let got = stretches(&[(100, 90), (500, 490)], &[Some(300), None]).unwrap();
        assert_eq!(got, vec![Stretch { key: 100, lead: 10, end: Some(300) }, Stretch { key: 500, lead: 10, end: None }]);
        // A decode time after the presentation time (a file that says so) gives no lead.
        assert_eq!(stretches(&[(100, 120)], &[None]).unwrap()[0].lead, 0);
        // The second part's key frame lies before the end of the first: only re-encoding cuts there.
        assert_eq!(stretches(&[(100, 100), (250, 250)], &[Some(300), Some(900)]), None);
        // A part that starts exactly where the one before ends is fine.
        assert!(stretches(&[(100, 100), (300, 300)], &[Some(300), Some(900)]).is_some());
    }

    #[test]
    fn missing_decode_times_are_filled_in() {
        // Windows' MP4 reader on an x264 file: some B-frames have no decode time.
        let mut d = DecodeTimes::default();
        let got: Vec<i64> = [(Some(2_666_666), 2_666_666), (None, 3_000_000), (Some(3_333_333), 3_666_666)]
            .iter()
            .map(|&(given, pts)| d.next(given, pts, 333_334))
            .collect();
        assert_eq!(got, vec![2_666_666, 3_000_000, 3_333_333]);
        // Never out of order, even if the file says so; the first frame without one uses its time.
        let mut d = DecodeTimes::default();
        assert_eq!(d.next(None, 500, 10), 500);
        assert_eq!(d.next(Some(100), 600, 10), 501);
    }

    #[test]
    fn missing_file_has_no_key_frames() {
        let dir = tempfile::tempdir().unwrap();
        assert!(keyframe(&dir.path().join("x.mp4"), 1.0, KeyDirection::AtOrBefore).is_err());
    }

    #[test]
    #[ignore = "needs a real file"]
    fn sample_order_real() {
        let p = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        let _mf = MfSession::start().unwrap();
        unsafe {
            let reader = open_reader(&p, false).unwrap();
            let (video, _) = find_streams(&reader);
            let video = video.unwrap();
            reader.SetStreamSelection(ALL_STREAMS, false).unwrap();
            reader.SetStreamSelection(video, true).unwrap();
            for _ in 0..12 {
                let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)).unwrap();
                let s = sample.unwrap();
                let dts = s.GetUINT64(&MFSampleExtension_DecodeTimestamp).ok().map(|d| d as i64);
                println!("pts {time} {:?} dur {:?} dts {dts:?} key {}", s.GetSampleTime().ok(), s.GetSampleDuration().ok(), is_key(&s));
            }
        }
    }

    /// `LUMEN_FILE=<video> LUMEN_OUT=<mp4> LUMEN_PARTS=2-6,20-24 cargo test --lib cut_parts_real -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn cut_parts_real() {
        let source = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        let target = std::path::PathBuf::from(std::env::var("LUMEN_OUT").unwrap());
        // One part (`LUMEN_PARTS=12.5-22.5`) is a trim; several are kept parts.
        let segments: Vec<crate::video_edit::Span> = std::env::var("LUMEN_PARTS")
            .unwrap_or_default()
            .split(',')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (a, b) = p.split_once('-').unwrap();
                crate::video_edit::Span { start: a.parse().unwrap(), end: b.parse().unwrap() }
            })
            .collect();
        // `LUMEN_VOLUME=-12` and `LUMEN_FADE=2` change the sound; `LUMEN_UNASKED=1` leaves the
        // lossless choice out and saves the whole video (to its end, or `LUMEN_END` seconds).
        let num = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok());
        let fade = num("LUMEN_FADE").unwrap_or(0.0);
        let sound = VideoEdit { volume_db: num("LUMEN_VOLUME").unwrap_or(0.0), fade_in: fade, fade_out: fade, ..VideoEdit::default() };
        let edit = if std::env::var_os("LUMEN_UNASKED").is_some() {
            VideoEdit { end: num("LUMEN_END"), ..sound }
        } else if let [only] = segments[..] {
            VideoEdit { start: only.start, end: Some(only.end), lossless: true, ..sound }
        } else {
            VideoEdit { segments, lossless: true, ..sound }
        };
        let _ = std::fs::remove_file(&target);
        let started = std::time::Instant::now();
        let got = crate::video_edit::export(&source, &target, &edit, 4, &AtomicBool::new(false), &|_| {});
        println!("export: {got:?} in {:.2} s", started.elapsed().as_secs_f64());
    }

    /// `LUMEN_FILE=<video> cargo test --lib keyframes_real -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn keyframes_real() {
        let p = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        for t in [0.0, 1.0, 2.5, 4.0] {
            let at = keyframe(&p, t, KeyDirection::AtOrBefore).unwrap();
            let before = keyframe(&p, t, KeyDirection::Before).unwrap();
            let after = keyframe(&p, t, KeyDirection::After).unwrap();
            println!("{t}: at/before {at:?}, before {before:?}, after {after:?}");
        }
    }
}
