//! Sound tags: reading them for the info panel and the player (lofty; WMA through the Windows
//! property store), copying them into saved sound, and the embedded cover picture.

use std::path::Path;

use lofty::config::WriteOptions;
use lofty::file::{FileType, TaggedFile};
use lofty::picture::PictureType;
use lofty::prelude::*;
use lofty::tag::{Tag, TagType};
use serde::{Deserialize, Serialize};

use crate::error::MediaError;

/// ReplayGain values as the file states them (R128 gains converted to the ReplayGain reference).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGain {
    pub track_gain_db: Option<f64>,
    pub track_peak: Option<f64>,
    pub album_gain_db: Option<f64>,
    pub album_peak: Option<f64>,
}

impl ReplayGain {
    pub fn is_empty(&self) -> bool {
        self == &ReplayGain::default()
    }
}

/// The tags a player shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track: Option<u32>,
    pub track_total: Option<u32>,
    pub disc: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub comment: Option<String>,
    pub lyrics: Option<String>,
    pub replay_gain: ReplayGain,
    /// The encoder that made the file (LAME version, tag value).
    pub encoder: Option<String>,
    /// Embedded pictures.
    pub pictures: u32,
}

fn tag_error(e: impl std::fmt::Display) -> MediaError {
    MediaError::Io(format!("tags: {e}"))
}

fn text(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
}

/// "-6.54 dB" / "+1.2" -> dB.
fn parse_gain(s: &str) -> Option<f64> {
    let v = s.trim().trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace());
    v.trim().replace('\u{2212}', "-").parse().ok().filter(|g: &f64| g.is_finite())
}

/// R128 gains are Q7.8 fixed point relative to -23 LUFS; ReplayGain is relative to -18 LUFS.
fn r128_to_replay_gain(s: &str) -> Option<f64> {
    s.trim().parse::<i32>().ok().map(|q| q as f64 / 256.0 + 5.0)
}

fn is_asf(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("wma" | "asf" | "wmv"))
}

/// The tag a player reads first: the file's primary tag type, else the first tag found.
fn main_tag(file: &TaggedFile) -> Option<&Tag> {
    file.primary_tag().or_else(|| file.first_tag())
}

fn from_tag(tag: &Tag) -> AudioTags {
    let s = |k: ItemKey| text(tag.get_string(k));
    let mut rg = ReplayGain {
        track_gain_db: tag.get_string(ItemKey::ReplayGainTrackGain).and_then(parse_gain),
        track_peak: tag.get_string(ItemKey::ReplayGainTrackPeak).and_then(parse_gain),
        album_gain_db: tag.get_string(ItemKey::ReplayGainAlbumGain).and_then(parse_gain),
        album_peak: tag.get_string(ItemKey::ReplayGainAlbumPeak).and_then(parse_gain),
    };
    if rg.track_gain_db.is_none() {
        rg.track_gain_db = tag.get_string(ItemKey::R128TrackGain).and_then(r128_to_replay_gain);
    }
    if rg.album_gain_db.is_none() {
        rg.album_gain_db = tag.get_string(ItemKey::R128AlbumGain).and_then(r128_to_replay_gain);
    }
    AudioTags {
        title: text(tag.title().as_deref()),
        artist: text(tag.artist().as_deref()),
        album_artist: s(ItemKey::AlbumArtist),
        album: text(tag.album().as_deref()),
        track: tag.track().filter(|&t| t > 0),
        track_total: tag.track_total().filter(|&t| t > 0),
        disc: tag.disk().filter(|&t| t > 0),
        disc_total: tag.disk_total().filter(|&t| t > 0),
        year: tag.date().map(|d| d.year as u32).filter(|&y| y > 0).or_else(|| s(ItemKey::Year).and_then(|y| y.get(..4)?.parse().ok())),
        genre: text(tag.genre().as_deref()),
        composer: s(ItemKey::Composer),
        comment: text(tag.comment().as_deref()),
        lyrics: s(ItemKey::Lyrics).or_else(|| s(ItemKey::UnsyncLyrics)),
        replay_gain: rg,
        encoder: s(ItemKey::EncoderSoftware).or_else(|| s(ItemKey::EncoderSettings)),
        pictures: tag.picture_count(),
    }
}

/// The LAME (or FFmpeg) encoder string in an MP3's first frame (the Xing/Info header).
fn mp3_encoder(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut head = vec![0u8; 256 * 1024];
    let mut f = std::fs::File::open(path).ok()?;
    let n = f.read(&mut head).ok()?;
    head.truncate(n);
    // Skip an ID3v2 tag (cover art can make it large; past the window there is nothing to find).
    let mut at = 0usize;
    if head.len() > 10 && &head[..3] == b"ID3" {
        let size = head[6..10].iter().fold(0usize, |a, &b| (a << 7) | (b & 0x7F) as usize);
        at = 10 + size + if head[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let window = head.get(at..(at + 4096).min(head.len()))?;
    let pos = window.windows(4).position(|w| w == b"LAME" || w == b"Lavf" || w == b"Lavc")?;
    let raw: String = window[pos..(pos + 9).min(window.len())].iter().take_while(|b| b.is_ascii_graphic()).map(|&b| b as char).collect();
    let name = raw.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
    Some(match name.strip_prefix("LAME") {
        Some(v) if !v.is_empty() => format!("LAME {v}"),
        _ => name.to_string(),
    })
}

/// All tags of a sound file; `None` when it has none. WMA goes through the Windows property store.
pub fn read_tags(path: &Path) -> Result<Option<AudioTags>, MediaError> {
    if is_asf(path) {
        return property_store_tags(path);
    }
    let file = lofty::read_from_path(path).map_err(tag_error)?;
    let mut tags = main_tag(&file).map(from_tag);
    if file.file_type() == FileType::Mpeg {
        if let Some(encoder) = mp3_encoder(path) {
            let t = tags.get_or_insert_with(AudioTags::default);
            if t.encoder.is_none() {
                t.encoder = Some(encoder);
            }
        }
    }
    Ok(tags.filter(|t| t != &AudioTags::default()))
}

/// The embedded front cover (else the first picture) as encoded bytes.
pub fn embedded_cover(path: &Path) -> Result<Option<Vec<u8>>, MediaError> {
    if is_asf(path) {
        return Ok(None);
    }
    let file = lofty::read_from_path(path).map_err(tag_error)?;
    let best = file
        .tags()
        .iter()
        .flat_map(|t| t.pictures())
        .max_by_key(|p| (p.pic_type() == PictureType::CoverFront, p.data().len()));
    Ok(best.map(|p| p.data().to_vec()))
}

/// Tag items that describe the samples (loudness) and so are wrong once they change.
const LOUDNESS_KEYS: [ItemKey; 6] = [
    ItemKey::ReplayGainTrackGain,
    ItemKey::ReplayGainTrackPeak,
    ItemKey::ReplayGainAlbumGain,
    ItemKey::ReplayGainAlbumPeak,
    ItemKey::R128TrackGain,
    ItemKey::R128AlbumGain,
];

/// Copies `source`'s tags and pictures into the newly written `target`, as the target format's
/// own tag type (ID3v2 for MP3 and WAV, MP4 ilst for M4A, Vorbis comments for FLAC and Opus;
/// WAV also gets RIFF INFO). With `samples_changed`, ReplayGain and R128 values are dropped.
/// A source without tags leaves the target as it is.
pub fn copy_tags(source: &Path, target: &Path, samples_changed: bool) -> Result<(), MediaError> {
    let mut tag = if is_asf(source) {
        match property_store_tags(source)? {
            Some(t) => to_tag(&t),
            None => return Ok(()),
        }
    } else {
        let file = match lofty::read_from_path(source) {
            Ok(f) => f,
            // A format lofty does not know (AMR, CAF, ...): there are no tags to carry.
            Err(e) => {
                eprintln!("lumen: no tags copied from {}: {e}", source.display());
                return Ok(());
            }
        };
        match main_tag(&file) {
            Some(t) => t.clone(),
            None => return Ok(()),
        }
    };
    if samples_changed {
        for k in LOUDNESS_KEYS {
            tag.remove_key(k);
        }
    }
    // The new file has its own length and encoder.
    for k in [ItemKey::Length, ItemKey::EncoderSoftware, ItemKey::EncoderSettings] {
        tag.remove_key(k);
    }
    if tag.item_count() == 0 && tag.picture_count() == 0 {
        return Ok(());
    }
    let target_type = lofty::read_from_path(target).map_err(tag_error)?.file_type();
    let mut kinds = vec![target_type.primary_tag_type()];
    if target_type == FileType::Wav {
        kinds.push(TagType::RiffInfo);
    }
    for kind in kinds {
        let mut out = tag.clone();
        if out.tag_type() != kind {
            out.re_map(kind);
        }
        if out.item_count() == 0 && out.picture_count() == 0 {
            continue;
        }
        out.save_to_path(target, WriteOptions::default()).map_err(tag_error)?;
    }
    Ok(())
}

/// Tag changes for one or many files: a field left out stays as it is; an empty text or a 0
/// removes it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TagPatch {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track: Option<u32>,
    pub track_total: Option<u32>,
    pub disc: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub comment: Option<String>,
}

impl TagPatch {
    pub fn is_empty(&self) -> bool {
        self == &TagPatch::default()
    }

    /// The patch that puts `t`'s values back for every field this patch changes.
    pub fn undo_of(&self, t: &AudioTags) -> TagPatch {
        let s = |changed: &Option<String>, old: &Option<String>| changed.as_ref().map(|_| old.clone().unwrap_or_default());
        let n = |changed: &Option<u32>, old: Option<u32>| changed.map(|_| old.unwrap_or(0));
        TagPatch {
            title: s(&self.title, &t.title),
            artist: s(&self.artist, &t.artist),
            album_artist: s(&self.album_artist, &t.album_artist),
            album: s(&self.album, &t.album),
            track: n(&self.track, t.track),
            track_total: n(&self.track_total, t.track_total),
            disc: n(&self.disc, t.disc),
            disc_total: n(&self.disc_total, t.disc_total),
            year: n(&self.year, t.year),
            genre: s(&self.genre, &t.genre),
            composer: s(&self.composer, &t.composer),
            comment: s(&self.comment, &t.comment),
        }
    }
}

fn apply_patch(tag: &mut Tag, p: &TagPatch) {
    fn text_field(tag: &mut Tag, v: &Option<String>, set: fn(&mut Tag, String), remove: fn(&mut Tag)) {
        match v.as_deref().map(str::trim) {
            None => {}
            Some("") => remove(tag),
            Some(s) => set(tag, s.to_string()),
        }
    }
    fn key_field(tag: &mut Tag, v: &Option<String>, key: ItemKey) {
        match v.as_deref().map(str::trim) {
            None => {}
            Some("") => tag.remove_key(key),
            Some(s) => {
                tag.insert_text(key, s.to_string());
            }
        }
    }
    fn number(tag: &mut Tag, v: Option<u32>, set: fn(&mut Tag, u32), remove: fn(&mut Tag)) {
        match v {
            None => {}
            Some(0) => remove(tag),
            Some(n) => set(tag, n),
        }
    }
    text_field(tag, &p.title, |t, v| t.set_title(v), |t| t.remove_title());
    text_field(tag, &p.artist, |t, v| t.set_artist(v), |t| t.remove_artist());
    key_field(tag, &p.album_artist, ItemKey::AlbumArtist);
    text_field(tag, &p.album, |t, v| t.set_album(v), |t| t.remove_album());
    number(tag, p.track, |t, v| t.set_track(v), |t| t.remove_track());
    number(tag, p.track_total, |t, v| t.set_track_total(v), |t| t.remove_track_total());
    number(tag, p.disc, |t, v| t.set_disk(v), |t| t.remove_disk());
    number(tag, p.disc_total, |t, v| t.set_disk_total(v), |t| t.remove_disk_total());
    match p.year {
        None => {}
        Some(0) => {
            tag.remove_date();
            tag.remove_key(ItemKey::Year);
        }
        Some(y) => {
            tag.remove_key(ItemKey::Year);
            tag.set_date(lofty::tag::items::Timestamp { year: y.min(9999) as u16, ..Default::default() });
        }
    }
    text_field(tag, &p.genre, |t, v| t.set_genre(v), |t| t.remove_genre());
    key_field(tag, &p.composer, ItemKey::Composer);
    text_field(tag, &p.comment, |t, v| t.set_comment(v), |t| t.remove_comment());
}

/// Changes the tags of `path` as `patch` says, in the file's own tag type (ID3v2 for MP3, Vorbis
/// comments for FLAC and Ogg, MP4 for M4A, ...); a file without one gets it, starting from any
/// other tag it has. WMA can't be written (lofty does not write ASF).
pub fn write_tags(path: &Path, patch: &TagPatch) -> Result<(), MediaError> {
    if is_asf(path) {
        return Err(MediaError::Unsupported("tags in WMA files can't be changed here".into()));
    }
    let mut file = lofty::read_from_path(path).map_err(|e| MediaError::Unsupported(format!("the tags of this file can't be changed: {e}")))?;
    let kind = file.primary_tag_type();
    if file.tag(kind).is_none() {
        let mut t = file.first_tag().cloned().unwrap_or_else(|| Tag::new(kind));
        if t.tag_type() != kind {
            t.re_map(kind);
        }
        file.insert_tag(t);
    }
    let tag = file.tag_mut(kind).ok_or_else(|| tag_error("no tag to write"))?;
    apply_patch(tag, patch);
    tag.save_to_path(path, WriteOptions::default()).map_err(tag_error)
}

/// A lofty tag holding `t` (for sources lofty cannot read, i.e. WMA).
fn to_tag(t: &AudioTags) -> Tag {
    let mut tag = Tag::new(TagType::Id3v2);
    if let Some(v) = &t.title {
        tag.set_title(v.clone());
    }
    if let Some(v) = &t.artist {
        tag.set_artist(v.clone());
    }
    if let Some(v) = &t.album {
        tag.set_album(v.clone());
    }
    if let Some(v) = &t.genre {
        tag.set_genre(v.clone());
    }
    if let Some(v) = &t.comment {
        tag.set_comment(v.clone());
    }
    if let Some(v) = t.track {
        tag.set_track(v);
    }
    if let Some(v) = &t.album_artist {
        tag.insert_text(ItemKey::AlbumArtist, v.clone());
    }
    if let Some(v) = &t.composer {
        tag.insert_text(ItemKey::Composer, v.clone());
    }
    if let Some(v) = t.year {
        tag.insert_text(ItemKey::Year, v.to_string());
    }
    tag
}

/// WMA tags from the Windows property store (lofty cannot read ASF).
fn property_store_tags(path: &Path) -> Result<Option<AudioTags>, MediaError> {
    use windows::core::{GUID, HSTRING};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantToBSTR, PropVariantToUInt32};
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreFromParsingName, GPS_DEFAULT};

    const MUSIC: GUID = GUID::from_u128(0x56a3372e_ce9c_11d2_9f0e_006097c686f6);
    const SUMMARY: GUID = GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9);
    const MEDIA_EXT: GUID = GUID::from_u128(0x64440492_4c8b_11d1_8b70_080036b11a03);
    let key = |fmtid: GUID, pid: u32| PROPERTYKEY { fmtid, pid };

    crate::wic::ensure_com();
    let store: IPropertyStore = unsafe { SHGetPropertyStoreFromParsingName(&HSTRING::from(path.as_os_str()), None, GPS_DEFAULT) }
        .map_err(|e| MediaError::Unsupported(format!("Windows can't read the tags: {}", e.message())))?;
    let string = |k: PROPERTYKEY| -> Option<String> {
        let v = unsafe { store.GetValue(&k) }.ok()?;
        let s = unsafe { PropVariantToBSTR(&v) }.ok()?.to_string();
        text(Some(&s))
    };
    let number = |k: PROPERTYKEY| -> Option<u32> {
        let v = unsafe { store.GetValue(&k) }.ok()?;
        unsafe { PropVariantToUInt32(&v) }.ok().filter(|&n| n > 0)
    };
    let tags = AudioTags {
        title: string(key(SUMMARY, 2)),
        artist: string(key(MUSIC, 2)),
        album_artist: string(key(MUSIC, 13)),
        album: string(key(MUSIC, 4)),
        track: number(key(MUSIC, 7)),
        year: number(key(MUSIC, 5)),
        genre: string(key(MUSIC, 11)),
        composer: string(key(MEDIA_EXT, 19)),
        comment: string(key(SUMMARY, 6)),
        ..Default::default()
    };
    Ok(Some(tags).filter(|t| t != &AudioTags::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(64, 64, image::Rgba([10, 120, 200, 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// A FLAC with title, artist, track, ReplayGain and a front cover.
    fn tagged_flac(dir: &Path) -> std::path::PathBuf {
        use crate::audio::{export, AudioEdit, AudioFormat};
        use std::sync::atomic::AtomicBool;
        let wav = dir.join("a.wav");
        crate::audio::tests::sine_wav(&wav, 44_100, 2, crate::audio::encode::WavSamples::Int16, 1.0);
        let flac = dir.join("song.flac");
        export(&wav, &flac, &AudioEdit::default(), AudioFormat::Flac, &AtomicBool::new(false), &|_| {}).unwrap();
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.set_title("Night Train".into());
        tag.set_artist("The Band".into());
        tag.set_album("Rails".into());
        tag.set_track(3);
        tag.insert_text(ItemKey::AlbumArtist, "Various".into());
        tag.insert_text(ItemKey::ReplayGainTrackGain, "-6.50 dB".into());
        tag.push_picture(
            lofty::picture::Picture::unchecked(png_bytes())
                .pic_type(PictureType::CoverFront)
                .mime_type(lofty::picture::MimeType::Png)
                .build(),
        );
        tag.save_to_path(&flac, WriteOptions::default()).unwrap();
        flac
    }

    #[test]
    fn patches_change_only_what_they_name_and_undo_puts_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let flac = tagged_flac(dir.path());
        let before = read_tags(&flac).unwrap().unwrap();
        let patch = TagPatch { title: Some("Day Train".into()), album: Some(String::new()), year: Some(1999), track_total: Some(12), ..Default::default() };
        let undo = patch.undo_of(&before);
        write_tags(&flac, &patch).unwrap();
        let t = read_tags(&flac).unwrap().unwrap();
        assert_eq!((t.title.as_deref(), t.album.as_deref(), t.year, t.track, t.track_total), (Some("Day Train"), None, Some(1999), Some(3), Some(12)));
        // Untouched: artist, album artist, ReplayGain and the cover.
        assert_eq!((t.artist.as_deref(), t.album_artist.as_deref(), t.pictures), (Some("The Band"), Some("Various"), 1));
        assert_eq!(t.replay_gain.track_gain_db, Some(-6.5));
        write_tags(&flac, &undo).unwrap();
        let back = read_tags(&flac).unwrap().unwrap();
        assert_eq!((back.title, back.album, back.year, back.track_total), (before.title, before.album, before.year, before.track_total));
    }

    #[test]
    fn a_file_without_tags_gets_its_own_kind() {
        use crate::audio::{export, AudioEdit, AudioFormat};
        use std::sync::atomic::AtomicBool;
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("a.wav");
        crate::audio::tests::sine_wav(&wav, 44_100, 1, crate::audio::encode::WavSamples::Int16, 0.5);
        let mp3 = dir.path().join("a.mp3");
        export(&wav, &mp3, &AudioEdit::default(), AudioFormat::Mp3, &AtomicBool::new(false), &|_| {}).unwrap();
        write_tags(&mp3, &TagPatch { artist: Some("  Someone ".into()), disc: Some(2), ..Default::default() }).unwrap();
        let t = read_tags(&mp3).unwrap().unwrap();
        assert_eq!((t.artist.as_deref(), t.disc), (Some("Someone"), Some(2)));
        assert!(write_tags(Path::new("x.wma"), &TagPatch::default()).is_err());
        assert!(TagPatch::default().is_empty());
    }

    #[test]
    fn tags_and_cover_follow_into_every_format() {
        use crate::audio::{export, AudioEdit, AudioFormat};
        use std::sync::atomic::AtomicBool;
        let dir = tempfile::tempdir().unwrap();
        let flac = tagged_flac(dir.path());
        let t = read_tags(&flac).unwrap().unwrap();
        assert_eq!((t.title.as_deref(), t.track, t.pictures), (Some("Night Train"), Some(3), 1));
        assert_eq!(t.replay_gain.track_gain_db, Some(-6.5));
        assert!(embedded_cover(&flac).unwrap().is_some());
        for format in [AudioFormat::Mp3, AudioFormat::Flac, AudioFormat::Opus, AudioFormat::Aac, AudioFormat::Wav] {
            let out = dir.path().join(format!("out.{}", format.extension()));
            // A volume change: ReplayGain no longer holds.
            export(&flac, &out, &AudioEdit { gain_db: -2.0, ..Default::default() }, format, &AtomicBool::new(false), &|_| {})
                .unwrap_or_else(|e| panic!("{format:?}: {e:?}"));
            let got = read_tags(&out).unwrap_or_else(|e| panic!("{format:?}: {e:?}")).unwrap_or_else(|| panic!("{format:?}: no tags"));
            assert_eq!(got.title.as_deref(), Some("Night Train"), "{format:?}");
            assert_eq!(got.artist.as_deref(), Some("The Band"), "{format:?}");
            assert_eq!(got.track, Some(3), "{format:?}");
            assert_eq!(got.replay_gain.track_gain_db, None, "{format:?}");
            if format != AudioFormat::Wav || got.pictures > 0 {
                assert_eq!(got.pictures, 1, "{format:?}");
            }
            // The audio is still readable after the tags went in.
            let (_, s) = crate::audio::decode::read_all(&out).unwrap_or_else(|e| panic!("{format:?}: {e:?}"));
            assert!(s.len() > 40_000, "{format:?}");
        }
        // A plain trim keeps ReplayGain.
        let out = dir.path().join("trim.flac");
        export(&flac, &out, &AudioEdit { start: 0.2, ..Default::default() }, AudioFormat::Flac, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(read_tags(&out).unwrap().unwrap().replay_gain.track_gain_db, Some(-6.5));
    }

    #[test]
    fn gains_parse() {
        assert_eq!(parse_gain("-6.54 dB"), Some(-6.54));
        assert_eq!(parse_gain("+1.20 dB"), Some(1.2));
        assert_eq!(parse_gain("0.988525"), Some(0.988525));
        assert_eq!(parse_gain("loud"), None);
        assert_eq!(r128_to_replay_gain("-2560"), Some(-5.0));
    }
}
