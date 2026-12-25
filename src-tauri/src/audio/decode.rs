//! Reading any audio (or the sound of a video) as interleaved `f32` frames. Symphonia (pure Rust:
//! MP3, AAC, ALAC, FLAC, WAV, AIFF, CAF, Vorbis, PCM in MP4/MKV/OGG) first; what it cannot read
//! (WMA, Opus, AC-3, ...) goes through Windows Media Foundation, and what neither can through
//! FFmpeg when it is installed (WavPack, APE, DSD, ...).

use std::fs::File;
use std::path::Path;

use serde::Serialize;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{self, Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTagKey};
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::error::MediaError;

/// What a stream of sound is.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Bits per sample of the stored samples (PCM, FLAC, ALAC); `None` for lossy codecs.
    pub bits: Option<u32>,
    /// The samples are stored exactly (PCM, FLAC, ALAC, WavPack, WMA Lossless).
    pub lossless: bool,
    /// Short codec name, e.g. "flac", "mp3", "aac".
    pub codec: String,
    /// Length in frames when the file says it.
    pub frames: Option<u64>,
    /// `frames` is an exact count (PCM sizes, FLAC STREAMINFO), not the container's estimate.
    pub frames_exact: bool,
    /// Speaker positions as a WAVEFORMATEXTENSIBLE channel mask (bit 0 front left, 1 front right,
    /// 2 centre, 3 LFE, ...); 0 when the file does not say.
    pub layout: u32,
    /// Average bitrate in kbit/s (the codec's when it states one, else size / length).
    pub bitrate_kbps: Option<u32>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// All tags (read with lofty); only `audio_info` fills this in.
    pub tags: Option<super::tags::AudioTags>,
}

impl AudioInfo {
    pub fn duration(&self) -> Option<f64> {
        self.frames.map(|f| f as f64 / self.sample_rate as f64)
    }
}

/// A run of decoded frames: `samples` is interleaved, `start` is the index of its first frame in
/// the stream.
pub struct Chunk {
    pub start: u64,
    pub samples: Vec<f32>,
}

pub trait AudioReader: Send {
    fn info(&self) -> &AudioInfo;
    /// The next decoded frames; `None` at the end.
    fn next_chunk(&mut self) -> Result<Option<Chunk>, MediaError>;
    /// Moves to (at or before) `frame`; the chunks that follow say where they really start.
    fn seek(&mut self, frame: u64) -> Result<(), MediaError>;
    /// Told the file's size once opened (for the bitrate).
    fn set_file_size(&mut self, _bytes: u64) {}
}

fn decode_error(e: impl std::fmt::Display) -> MediaError {
    MediaError::Decode(format!("audio: {e}"))
}

/// Opens the first sound track of `path`.
pub fn open(path: &Path) -> Result<Box<dyn AudioReader>, MediaError> {
    let bytes = match std::fs::metadata(path) {
        Ok(md) if md.is_file() => md.len(),
        Ok(_) => return Err(MediaError::NotFound(format!("{} is not a file", path.display()))),
        Err(e) => return Err(MediaError::from(e)),
    };
    let mut reader: Box<dyn AudioReader> = match SymReader::open(path) {
        Ok(r) => Box::new(r),
        Err(sym) => match crate::audio::mf::MfReader::open(path) {
            Ok(r) => Box::new(r),
            Err(mf) => match crate::audio::ffmpeg_reader::FfmpegReader::open(path) {
                Ok(r) => Box::new(r),
                Err(ff) => {
                    eprintln!("lumen: {} can't be read as audio ({sym}; Windows: {mf}; FFmpeg: {ff})", path.display());
                    let missing = matches!(&ff, MediaError::Unsupported(m) if m == crate::ffmpeg::MISSING);
                    return Err(MediaError::Unsupported(
                        if missing { "this sound can't be read without FFmpeg" } else { "this sound can't be read" }.to_string(),
                    ));
                }
            },
        },
    };
    reader.set_file_size(bytes);
    Ok(reader)
}

/// Average kbit/s from the file size and length (tags and cover art included, as players show it).
pub fn size_bitrate(bytes: u64, frames: Option<u64>, rate: u32) -> Option<u32> {
    let seconds = frames? as f64 / rate.max(1) as f64;
    (seconds > 0.5).then(|| (bytes as f64 * 8.0 / seconds / 1000.0).round() as u32)
}

const LOSSLESS: &[codecs::CodecType] = &[
    codecs::CODEC_TYPE_FLAC,
    codecs::CODEC_TYPE_ALAC,
    codecs::CODEC_TYPE_WAVPACK,
    codecs::CODEC_TYPE_PCM_S8,
    codecs::CODEC_TYPE_PCM_S16LE,
    codecs::CODEC_TYPE_PCM_S16BE,
    codecs::CODEC_TYPE_PCM_S24LE,
    codecs::CODEC_TYPE_PCM_S24BE,
    codecs::CODEC_TYPE_PCM_S32LE,
    codecs::CODEC_TYPE_PCM_S32BE,
    codecs::CODEC_TYPE_PCM_U8,
    codecs::CODEC_TYPE_PCM_U16LE,
    codecs::CODEC_TYPE_PCM_U16BE,
    codecs::CODEC_TYPE_PCM_U24LE,
    codecs::CODEC_TYPE_PCM_U24BE,
    codecs::CODEC_TYPE_PCM_U32LE,
    codecs::CODEC_TYPE_PCM_U32BE,
    codecs::CODEC_TYPE_PCM_F32LE,
    codecs::CODEC_TYPE_PCM_F32BE,
    codecs::CODEC_TYPE_PCM_F64LE,
    codecs::CODEC_TYPE_PCM_F64BE,
];

const FLOAT64_PCM: &[codecs::CodecType] = &[codecs::CODEC_TYPE_PCM_F64LE, codecs::CODEC_TYPE_PCM_F64BE];
const FLOAT32_PCM: &[codecs::CodecType] = &[codecs::CODEC_TYPE_PCM_F32LE, codecs::CODEC_TYPE_PCM_F32BE];

/// The stored bits per sample: 32 or 64 for float PCM, else what the codec says.
fn stored_bits(codec: codecs::CodecType, said: Option<u32>) -> Option<u32> {
    if FLOAT64_PCM.contains(&codec) {
        Some(64)
    } else if FLOAT32_PCM.contains(&codec) {
        Some(32)
    } else {
        said
    }
}

/// The MPEG-4 audio object type an AudioSpecificConfig starts with (2 = AAC-LC, 5 = SBR / HE-AAC,
/// 29 = PS / HE-AAC v2); 31 escapes to 32 + the next six bits.
pub fn aac_object_type(asc: &[u8]) -> Option<u8> {
    let first = *asc.first()?;
    let kind = first >> 3;
    if kind != 31 {
        return Some(kind);
    }
    let second = *asc.get(1)?;
    Some(32 + (((first & 0x07) << 3) | (second >> 5)))
}

/// Symphonia's AAC decoder handles AAC-LC only; HE-AAC (SBR, PS) decodes as the LC core at half
/// the rate, so those streams go to Windows Media Foundation instead.
fn is_he_aac(params: &codecs::CodecParameters) -> bool {
    params.codec == codecs::CODEC_TYPE_AAC
        && params.extra_data.as_deref().and_then(aac_object_type).is_some_and(|k| k == 5 || k == 29)
}

struct SymReader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    info: AudioInfo,
    /// Converts the track's time base to frames.
    tb: Option<symphonia::core::units::TimeBase>,
    buffer: Option<SampleBuffer<f32>>,
    /// Frame index where the next chunk starts when packets have no usable time stamps.
    next: u64,
    /// Added to packet times: a chained Ogg stream starts its clock again at zero.
    offset: i64,
    /// A new chained stream began: its first packet sets `offset`.
    rebase: bool,
    /// The first chunk, decoded while opening to check the stream (AAC).
    pending: Option<Chunk>,
}

// The boxed reader and decoder are only used from the thread that owns the `SymReader`.
unsafe impl Send for SymReader {}

/// An Ogg file with more than one group of logical streams (a radio rip, joined Ogg/Opus files):
/// a page that begins a stream comes after pages that do not. Walks the page headers only.
pub fn ogg_is_chained(path: &Path) -> bool {
    use std::io::{BufReader, Read};
    let Ok(file) = File::open(path) else { return false };
    let mut r = BufReader::with_capacity(64 * 1024, file);
    let mut head = [0u8; 27];
    let mut seen_data = false;
    loop {
        if r.read_exact(&mut head).is_err() || &head[..4] != b"OggS" {
            return false;
        }
        let first = head[5] & 0x02 != 0;
        if first && seen_data {
            return true;
        }
        seen_data |= !first;
        let mut table = vec![0u8; head[26] as usize];
        if r.read_exact(&mut table).is_err() {
            return false;
        }
        let body: i64 = table.iter().map(|&b| b as i64).sum();
        if r.seek_relative(body).is_err() {
            return false;
        }
    }
}

/// The first track that carries sound.
fn sound_track(format: &dyn FormatReader) -> Option<&symphonia::core::formats::Track> {
    format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some())
}

impl SymReader {
    fn open(path: &Path) -> Result<SymReader, MediaError> {
        let file = File::open(path)?;
        // Symphonia's Ogg reader skips the first part of a chained file when it can seek (its
        // end-of-stream probe lands in the last part): chained files are read straight through.
        let mss = if ogg_is_chained(path) {
            MediaSourceStream::new(Box::new(symphonia::core::io::ReadOnlySource::new(file)), Default::default())
        } else {
            MediaSourceStream::new(Box::new(file), Default::default())
        };
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
            .map_err(decode_error)?;
        let mut format = probed.format;
        let track = sound_track(format.as_ref()).ok_or_else(|| decode_error("no sound track"))?;
        let params = track.codec_params.clone();
        let id = track.id;
        if is_he_aac(&params) {
            return Err(decode_error("HE-AAC is decoded by Windows"));
        }
        let decoder = super::opus_dec::codecs().make(&params, &DecoderOptions::default()).map_err(decode_error)?;
        let codec = super::opus_dec::codecs()
            .get_codec(params.codec)
            .map(|d| d.short_name.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let sample_rate = params.sample_rate.ok_or_else(|| decode_error("no sample rate"))?;
        let layout = params.channels.filter(|c| c.count() > 0).ok_or_else(|| decode_error("no channels"))?;
        let lossless = LOSSLESS.contains(&params.codec);
        let exact = lossless && params.codec != codecs::CODEC_TYPE_ALAC && params.n_frames.is_some_and(|n| n > 0);
        let mut info = AudioInfo {
            sample_rate,
            channels: layout.count() as u16,
            bits: stored_bits(params.codec, params.bits_per_sample),
            lossless,
            codec,
            frames: params.n_frames.filter(|&n| n > 0),
            frames_exact: exact,
            layout: layout.bits(),
            bitrate_kbps: None,
            title: None,
            artist: None,
            album: None,
            tags: None,
        };
        // Tags from the container, else from metadata read while probing (ID3 in front of MP3).
        let mut read_tags = |tags: &[symphonia::core::meta::Tag]| {
            for t in tags {
                let value = || Some(t.value.to_string()).filter(|v| !v.trim().is_empty());
                match t.std_key {
                    Some(StandardTagKey::TrackTitle) if info.title.is_none() => info.title = value(),
                    Some(StandardTagKey::Artist) if info.artist.is_none() => info.artist = value(),
                    Some(StandardTagKey::Album) if info.album.is_none() => info.album = value(),
                    _ => {}
                }
            }
        };
        if let Some(rev) = format.metadata().current() {
            read_tags(rev.tags());
        }
        if let Some(meta) = probed.metadata.get() {
            if let Some(rev) = meta.current() {
                read_tags(rev.tags());
            }
        }
        let mut reader = SymReader {
            format,
            decoder,
            track: id,
            info,
            tb: params.time_base,
            buffer: None,
            next: 0,
            offset: 0,
            rebase: false,
            pending: None,
        };
        if params.codec == codecs::CODEC_TYPE_AAC {
            // Implicit SBR is only seen in the decoded rate: check the first packet.
            reader.pending = reader.decode_next()?;
        }
        Ok(reader)
    }

    fn frame_of(&self, ts: u64) -> Option<u64> {
        let t = self.tb?.calc_time(ts);
        Some(((t.seconds as f64 + t.frac) * self.info.sample_rate as f64).round() as u64)
    }

    /// A chained Ogg file began a new logical stream: follow its track with a new decoder.
    fn restart_stream(&mut self) -> Result<(), MediaError> {
        let track = sound_track(self.format.as_ref()).ok_or_else(|| decode_error("the next part has no sound"))?;
        let params = track.codec_params.clone();
        let rate = params.sample_rate.unwrap_or(self.info.sample_rate);
        let channels = params.channels.map_or(self.info.channels as usize, |c| c.count());
        if rate != self.info.sample_rate || channels != self.info.channels as usize {
            return Err(decode_error(format!(
                "the next part of this file is {rate} Hz / {channels} channels (was {} Hz / {})",
                self.info.sample_rate, self.info.channels
            )));
        }
        self.decoder = super::opus_dec::codecs().make(&params, &DecoderOptions::default()).map_err(decode_error)?;
        self.track = track.id;
        self.tb = params.time_base;
        self.rebase = true;
        Ok(())
    }

    fn decode_next(&mut self) -> Result<Option<Chunk>, MediaError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(SymError::ResetRequired) => {
                    self.restart_stream()?;
                    continue;
                }
                Err(e) => return Err(decode_error(e)),
            };
            if packet.track_id() != self.track {
                continue;
            }
            let raw = self.frame_of(packet.ts());
            if self.rebase {
                self.rebase = false;
                self.offset = self.next as i64 - raw.unwrap_or(0) as i64;
            }
            let start = raw.map_or(self.next, |f| (f as i64 + self.offset).max(0) as u64);
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                // A damaged packet is skipped, as players do.
                Err(SymError::DecodeError(e)) => {
                    eprintln!("lumen: skipped a damaged audio packet: {e}");
                    continue;
                }
                Err(e) => return Err(decode_error(e)),
            };
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let spec = *decoded.spec();
            if spec.rate != self.info.sample_rate {
                return Err(decode_error(format!("decodes at {} Hz, not the {} Hz the file states", spec.rate, self.info.sample_rate)));
            }
            let channels = self.info.channels as usize;
            if spec.channels.count() != channels {
                return Err(decode_error("the number of channels changes part-way through"));
            }
            let buffer = match &mut self.buffer {
                Some(b) if b.capacity() >= frames * channels => b,
                slot => slot.insert(SampleBuffer::new(frames as u64, spec)),
            };
            buffer.copy_interleaved_ref(decoded);
            let mut samples = buffer.samples().to_vec();
            samples.truncate(frames * channels);
            self.next = start + frames as u64;
            return Ok(Some(Chunk { start, samples }));
        }
    }
}

impl AudioReader for SymReader {
    fn info(&self) -> &AudioInfo {
        &self.info
    }

    fn set_file_size(&mut self, bytes: u64) {
        self.info.bitrate_kbps = size_bitrate(bytes, self.info.frames, self.info.sample_rate);
    }

    fn next_chunk(&mut self) -> Result<Option<Chunk>, MediaError> {
        if let Some(c) = self.pending.take() {
            return Ok(Some(c));
        }
        self.decode_next()
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        self.pending = None;
        let seconds = frame as f64 / self.info.sample_rate as f64;
        let to = SeekTo::Time { time: Time::from(seconds), track_id: Some(self.track) };
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(done) => {
                self.decoder.reset();
                self.offset = 0;
                self.rebase = false;
                self.next = self.frame_of(done.actual_ts).unwrap_or(0);
                Ok(())
            }
            Err(e) => Err(decode_error(format!("seek: {e}"))),
        }
    }
}

/// Reads all of `path` (for tests and short files).
#[cfg(test)]
pub fn read_all(path: &Path) -> Result<(AudioInfo, Vec<f32>), MediaError> {
    let mut r = open(path)?;
    let mut out = Vec::new();
    while let Some(c) = r.next_chunk()? {
        out.extend_from_slice(&c.samples);
    }
    Ok((r.info().clone(), out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_object_types() {
        // AAC-LC, 44.1 kHz, stereo.
        assert_eq!(aac_object_type(&[0x12, 0x10]), Some(2));
        // Explicit SBR (HE-AAC v1): object type 5.
        assert_eq!(aac_object_type(&[0x2B, 0x92, 0x08, 0x00]), Some(5));
        // PS (HE-AAC v2): object type 29 = 0b11101.
        assert_eq!(aac_object_type(&[0xEB, 0x09, 0x88, 0x00]), Some(29));
        // Escape: 31, then 6 bits = 10 -> 42 (USAC).
        assert_eq!(aac_object_type(&[0xF9, 0x40]), Some(42));
        assert_eq!(aac_object_type(&[]), None);
        let mut p = codecs::CodecParameters::new();
        p.for_codec(codecs::CODEC_TYPE_AAC).with_extra_data(vec![0x2B, 0x92, 0x08, 0x00].into_boxed_slice());
        assert!(is_he_aac(&p));
        p.with_extra_data(vec![0x12, 0x10].into_boxed_slice());
        assert!(!is_he_aac(&p));
    }

    #[test]
    fn float_bits_are_stored_bits() {
        assert_eq!(stored_bits(codecs::CODEC_TYPE_PCM_F64LE, Some(32)), Some(64));
        assert_eq!(stored_bits(codecs::CODEC_TYPE_PCM_F32LE, None), Some(32));
        assert_eq!(stored_bits(codecs::CODEC_TYPE_PCM_S32LE, Some(32)), Some(32));
        assert_eq!(stored_bits(codecs::CODEC_TYPE_MP3, None), None);
    }

    #[test]
    fn bitrate_from_size() {
        assert_eq!(size_bitrate(40_000 * 10, Some(441_000), 44_100), Some(320));
        assert_eq!(size_bitrate(1000, Some(10), 44_100), None);
        assert_eq!(size_bitrate(1000, None, 44_100), None);
    }
}
