//! Audio through Windows Media Foundation: reading what Symphonia can't (WMA, Opus, AC-3, ...) and
//! writing MP3 and AAC (M4A).

use std::path::Path;

use windows::core::{Error as WinError, GUID, HSTRING};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use super::decode::{AudioInfo, AudioReader, Chunk};
use crate::error::MediaError;
use crate::transcode::{find_streams, new_type, MfSession, ALL_STREAMS, ENDOFSTREAM, MEDIA_SOURCE};

const HNS: f64 = 10_000_000.0;

fn mf_error(e: WinError) -> MediaError {
    MediaError::Unsupported(format!("Windows can't handle this sound: {}", e.message()))
}

pub struct MfReader {
    // Field order: the reader is released before Media Foundation shuts down.
    reader: IMFSourceReader,
    stream: u32,
    info: AudioInfo,
    _mf: MfSession,
}

// Media Foundation objects here are free-threaded (MTA); the reader is used by one thread at a time.
unsafe impl Send for MfReader {}

impl MfReader {
    pub fn open(path: &Path) -> Result<MfReader, MediaError> {
        let mf = MfSession::start().map_err(mf_error)?;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).map_err(mf_error)?;
            let (_, audio) = find_streams(&reader);
            let stream = audio.ok_or_else(|| MediaError::Unsupported("no sound track".into()))?;
            reader.SetStreamSelection(ALL_STREAMS, false).map_err(mf_error)?;
            reader.SetStreamSelection(stream, true).map_err(mf_error)?;
            let native = reader.GetNativeMediaType(stream, 0).map_err(mf_error)?;
            let subtype = native.GetGUID(&MF_MT_SUBTYPE).unwrap_or(GUID::zeroed());
            let native_bits = native.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).ok();
            reader
                .SetCurrentMediaType(stream, None, &new_type(&MFMediaType_Audio, &MFAudioFormat_Float).map_err(mf_error)?)
                .map_err(mf_error)?;
            let current = reader.GetCurrentMediaType(stream).map_err(mf_error)?;
            let sample_rate = current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).map_err(mf_error)?;
            let channels = current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).map_err(mf_error)? as u16;
            let frames = reader
                .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION)
                .ok()
                .and_then(|pv| u64::try_from(&pv).ok())
                .map(|d| (d as f64 / HNS * sample_rate as f64).round() as u64);
            let layout = current.GetUINT32(&MF_MT_AUDIO_CHANNEL_MASK).or_else(|_| native.GetUINT32(&MF_MT_AUDIO_CHANNEL_MASK)).unwrap_or(0);
            let bitrate = reader
                .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_AUDIO_ENCODING_BITRATE)
                .ok()
                .and_then(|pv| u32::try_from(&pv).ok())
                .filter(|&b| b > 0)
                .map(|b| (b as f64 / 1000.0).round() as u32);
            let (codec, lossless) = codec_name(&subtype);
            let info = AudioInfo {
                sample_rate,
                channels,
                bits: if lossless { native_bits.filter(|b| *b > 0) } else { None },
                lossless,
                codec: codec.to_string(),
                frames,
                // MF_PD_DURATION is the container's estimate.
                frames_exact: false,
                layout,
                bitrate_kbps: bitrate,
                title: None,
                artist: None,
                album: None,
                tags: None,
            };
            Ok(MfReader { reader, stream, info, _mf: mf })
        }
    }
}

fn codec_name(subtype: &GUID) -> (&'static str, bool) {
    let table: [(&GUID, &str, bool); 10] = [
        (&MFAudioFormat_WMAudioV8, "wma", false),
        (&MFAudioFormat_WMAudioV9, "wma pro", false),
        (&MFAudioFormat_WMAudio_Lossless, "wma lossless", true),
        (&MFAudioFormat_Opus, "opus", false),
        (&MFAudioFormat_Dolby_AC3, "ac-3", false),
        (&MFAudioFormat_Dolby_DDPlus, "e-ac-3", false),
        (&MFAudioFormat_AAC, "aac", false),
        (&MFAudioFormat_MP3, "mp3", false),
        (&MFAudioFormat_FLAC, "flac", true),
        (&MFAudioFormat_ALAC, "alac", true),
    ];
    if let Some((_, n, l)) = table.iter().find(|(g, _, _)| *g == subtype) {
        return (n, *l);
    }
    // Some sources name the codec by its four-letter code in the GUID's first field.
    match &subtype.data1.to_be_bytes() {
        b"alac" | b"ALAC" => ("alac", true),
        b"flac" | b"fLaC" => ("flac", true),
        b"opus" | b"Opus" => ("opus", false),
        b"ac-3" | b"AC-3" => ("ac-3", false),
        _ => ("audio", false),
    }
}

impl AudioReader for MfReader {
    fn info(&self) -> &AudioInfo {
        &self.info
    }

    fn set_file_size(&mut self, bytes: u64) {
        if self.info.bitrate_kbps.is_none() {
            self.info.bitrate_kbps = super::decode::size_bitrate(bytes, self.info.frames, self.info.sample_rate);
        }
    }

    fn next_chunk(&mut self) -> Result<Option<Chunk>, MediaError> {
        unsafe {
            loop {
                let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                self.reader
                    .ReadSample(self.stream, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))
                    .map_err(mf_error)?;
                let Some(sample) = sample else {
                    if flags & ENDOFSTREAM != 0 {
                        return Ok(None);
                    }
                    continue;
                };
                let buffer = sample.ConvertToContiguousBuffer().map_err(mf_error)?;
                let (mut data, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
                buffer.Lock(&mut data, None, Some(&mut len)).map_err(mf_error)?;
                let floats = std::slice::from_raw_parts(data as *const f32, len as usize / 4).to_vec();
                buffer.Unlock().map_err(mf_error)?;
                let start = (time.max(0) as f64 / HNS * self.info.sample_rate as f64).round() as u64;
                if floats.is_empty() {
                    continue;
                }
                return Ok(Some(Chunk { start, samples: floats }));
            }
        }
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        let t = (frame as f64 / self.info.sample_rate as f64 * HNS) as i64;
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(t)).map_err(mf_error) }
    }
}

/// Which lossy format a [`MfWriter`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfFormat {
    Mp3,
    /// AAC-LC in M4A (192 kbit/s is the most Windows' encoder makes).
    Aac,
}

/// Writes 16-bit PCM (44.1 or 48 kHz, 1 or 2 channels) as MP3 or AAC with the Windows encoders.
pub struct MfWriter {
    writer: IMFSinkWriter,
    sink: u32,
    rate: u32,
    channels: u16,
    written: u64,
    _mf: MfSession,
}

unsafe impl Send for MfWriter {}

impl MfWriter {
    /// `kbps`: MP3 128-320, AAC 96, 128, 160 or 192 (what the Windows encoders accept).
    pub fn create(target: &Path, format: MfFormat, rate: u32, channels: u16, kbps: u32) -> Result<MfWriter, MediaError> {
        let mf = MfSession::start().map_err(mf_error)?;
        unsafe {
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(target.as_os_str()), None, None).map_err(mf_error)?;
            let subtype = match format {
                MfFormat::Mp3 => MFAudioFormat_MP3,
                MfFormat::Aac => MFAudioFormat_AAC,
            };
            let bytes_per_second = kbps * 1000 / 8;
            let out = new_type(&MFMediaType_Audio, &subtype).map_err(mf_error)?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).map_err(mf_error)?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32).map_err(mf_error)?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second).map_err(mf_error)?;
            if format == MfFormat::Aac {
                out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(mf_error)?;
            }
            let sink = writer.AddStream(&out).map_err(mf_error)?;
            let input = new_type(&MFMediaType_Audio, &MFAudioFormat_PCM).map_err(mf_error)?;
            let block = channels as u32 * 2;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).map_err(mf_error)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32).map_err(mf_error)?;
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(mf_error)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block).map_err(mf_error)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, block * rate).map_err(mf_error)?;
            input.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1).map_err(mf_error)?;
            writer.SetInputMediaType(sink, &input, None).map_err(mf_error)?;
            writer.BeginWriting().map_err(mf_error)?;
            Ok(MfWriter { writer, sink, rate, channels, written: 0, _mf: mf })
        }
    }

    /// Interleaved 16-bit samples.
    pub fn write(&mut self, pcm: &[i16]) -> Result<(), MediaError> {
        if pcm.is_empty() {
            return Ok(());
        }
        let frames = (pcm.len() / self.channels as usize) as u64;
        unsafe {
            let bytes = (pcm.len() * 2) as u32;
            let buffer = MFCreateMemoryBuffer(bytes).map_err(mf_error)?;
            let mut data = std::ptr::null_mut::<u8>();
            buffer.Lock(&mut data, None, None).map_err(mf_error)?;
            if data.is_null() {
                return Err(mf_error(WinError::from_hresult(E_POINTER)));
            }
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, data, bytes as usize);
            buffer.Unlock().map_err(mf_error)?;
            buffer.SetCurrentLength(bytes).map_err(mf_error)?;
            let sample = MFCreateSample().map_err(mf_error)?;
            sample.AddBuffer(&buffer).map_err(mf_error)?;
            let at = |f: u64| (f as f64 * HNS / self.rate as f64).round() as i64;
            sample.SetSampleTime(at(self.written)).map_err(mf_error)?;
            sample.SetSampleDuration(at(self.written + frames) - at(self.written)).map_err(mf_error)?;
            self.writer.WriteSample(self.sink, &sample).map_err(mf_error)?;
        }
        self.written += frames;
        Ok(())
    }

    pub fn finish(self) -> Result<(), MediaError> {
        unsafe { self.writer.Finalize().map_err(mf_error) }
    }
}
