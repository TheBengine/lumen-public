//! Writing processed audio: WAV and FLAC (lossless, any sample rate, 16/24-bit integer or 32-bit
//! float WAV), MP3 and AAC (Windows encoders) and Opus (libopus in Ogg).

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, Stream};
use flacenc::error::Verify;
use flacenc::source::{Context, Fill, FrameBuf};

use super::mf::{MfFormat, MfWriter};
use crate::error::MediaError;

/// Something processed samples (interleaved `f32`, -1..1) are written to.
pub trait Sink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError>;
    fn finish(self: Box<Self>) -> Result<(), MediaError>;
}

fn io(e: std::io::Error) -> MediaError {
    MediaError::from(e)
}

/// Turns float samples into `bits`-bit integers. With `dither`, adds triangular (TPDF) noise of
/// one least significant bit, so quiet passages fade out smoothly instead of distorting. Without
/// it, samples that came from integers of the same width come back exactly.
pub struct Quantizer {
    scale: f64,
    dither: bool,
    state: u32,
}

impl Quantizer {
    pub fn new(bits: u32, dither: bool) -> Quantizer {
        Quantizer { scale: (1u64 << (bits - 1)) as f64, dither, state: 0x9E37_79B9 }
    }

    fn noise(&mut self) -> f64 {
        // xorshift32: cheap, and plenty for dither.
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        self.state as f64 / u32::MAX as f64
    }

    pub fn convert(&mut self, x: f32) -> i32 {
        let mut v = (x as f64).clamp(-1.0, 1.0) * self.scale;
        if self.dither {
            v += self.noise() - self.noise();
        }
        v.round().clamp(-self.scale, self.scale - 1.0) as i32
    }
}

// ---------------------------------------------------------------- WAV

/// How a WAV stores its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavSamples {
    Int16,
    Int24,
    Int32,
    Float32,
}

impl WavSamples {
    fn bits(self) -> u16 {
        match self {
            WavSamples::Int16 => 16,
            WavSamples::Int24 => 24,
            WavSamples::Int32 | WavSamples::Float32 => 32,
        }
    }
}

pub struct WavSink {
    out: BufWriter<File>,
    kind: WavSamples,
    rate: u32,
    channels: u16,
    quant: Quantizer,
    data_bytes: u64,
    /// Speaker positions written to the header (0: the usual layout for the count).
    layout: u32,
}

impl WavSink {
    pub fn create(target: &Path, rate: u32, channels: u16, kind: WavSamples, dither: bool) -> Result<WavSink, MediaError> {
        let mut out = BufWriter::new(File::create(target).map_err(io)?);
        out.write_all(&wav_header(rate, channels, kind, 0, 0)).map_err(io)?;
        Ok(WavSink { out, kind, rate, channels, quant: Quantizer::new(kind.bits() as u32, dither), data_bytes: 0, layout: 0 })
    }

    /// Records the source's speaker positions (a WAVEFORMATEXTENSIBLE mask matching the count).
    pub fn set_layout(&mut self, mask: u32) {
        if mask.count_ones() == self.channels as u32 {
            self.layout = mask;
        }
    }
}

/// RIFF header for `data_bytes` of samples. WAVE_FORMAT_EXTENSIBLE (as Windows expects) for more
/// than two channels or more than 16 bits.
pub(crate) fn wav_header(rate: u32, channels: u16, kind: WavSamples, data_bytes: u32, layout: u32) -> Vec<u8> {
    let bits = kind.bits();
    let float = kind == WavSamples::Float32;
    let extensible = channels > 2 || bits > 16;
    let block = channels * bits / 8;
    let mut fmt = Vec::new();
    let tag: u16 = if extensible {
        0xFFFE
    } else if float {
        3
    } else {
        1
    };
    fmt.extend_from_slice(&tag.to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * block as u32).to_le_bytes());
    fmt.extend_from_slice(&block.to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    if extensible {
        fmt.extend_from_slice(&22u16.to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes()); // valid bits
        let mask = if layout != 0 { layout } else { super::mix::default_layout(channels as usize) };
        fmt.extend_from_slice(&mask.to_le_bytes());
        // KSDATAFORMAT_SUBTYPE_PCM / _IEEE_FLOAT: {0000000x-0000-0010-8000-00aa00389b71}
        fmt.extend_from_slice(&(if float { 3u32 } else { 1u32 }).to_le_bytes());
        fmt.extend_from_slice(&[0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    }
    let mut h = Vec::with_capacity(fmt.len() + 28);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(4 + 8 + fmt.len() as u32 + 8).saturating_add(data_bytes).to_le_bytes());
    h.extend_from_slice(b"WAVE");
    h.extend_from_slice(b"fmt ");
    h.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    h.extend_from_slice(&fmt);
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_bytes.to_le_bytes());
    h
}

impl Sink for WavSink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        let mut bytes = Vec::with_capacity(samples.len() * 4);
        for &x in samples {
            match self.kind {
                WavSamples::Int16 => bytes.extend_from_slice(&(self.quant.convert(x) as i16).to_le_bytes()),
                WavSamples::Int24 => bytes.extend_from_slice(&self.quant.convert(x).to_le_bytes()[..3]),
                WavSamples::Int32 => bytes.extend_from_slice(&self.quant.convert(x).to_le_bytes()),
                WavSamples::Float32 => bytes.extend_from_slice(&x.to_le_bytes()),
            }
        }
        self.data_bytes += bytes.len() as u64;
        if self.data_bytes > u32::MAX as u64 - 1024 {
            return Err(MediaError::Unsupported("the sound is too long for a WAV file (4 GB); save as FLAC instead".into()));
        }
        self.out.write_all(&bytes).map_err(io)
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        let WavSink { out, kind, rate, channels, data_bytes, layout, .. } = *self;
        let mut file = out.into_inner().map_err(|e| io(e.into_error()))?;
        // The header is the same length; now with the real sizes.
        file.seek(SeekFrom::Start(0)).map_err(io)?;
        file.write_all(&wav_header(rate, channels, kind, data_bytes as u32, layout)).map_err(io)?;
        file.sync_all().map_err(io)
    }
}

// ---------------------------------------------------------------- FLAC

const FLAC_BLOCK: usize = 4096;

/// FLAC, encoded frame by frame straight to the file (memory stays small for long recordings).
pub struct FlacSink {
    out: BufWriter<File>,
    config: flacenc::error::Verified<flacenc::config::Encoder>,
    header: Stream,
    buf: (FrameBuf, Context),
    pending: Vec<i32>,
    channels: usize,
    quant: Quantizer,
}

fn flac_error(e: impl std::fmt::Debug) -> MediaError {
    MediaError::Io(format!("FLAC encoding failed: {e:?}"))
}

fn stream_bytes(stream: &Stream) -> Result<Vec<u8>, MediaError> {
    let mut sink = ByteSink::new();
    stream.write(&mut sink).map_err(flac_error)?;
    Ok(sink.as_slice().to_vec())
}

impl FlacSink {
    pub fn create(target: &Path, rate: u32, channels: u16, bits: u32, dither: bool) -> Result<FlacSink, MediaError> {
        let channels = channels as usize;
        let config = flacenc::config::Encoder::default().into_verified().map_err(flac_error)?;
        let mut header = Stream::new(rate as usize, channels, bits as usize).map_err(flac_error)?;
        header.stream_info_mut().set_block_sizes(FLAC_BLOCK, FLAC_BLOCK).map_err(flac_error)?;
        let mut out = BufWriter::new(File::create(target).map_err(io)?);
        out.write_all(&stream_bytes(&header)?).map_err(io)?;
        Ok(FlacSink {
            out,
            config,
            header,
            buf: (FrameBuf::with_size(channels, FLAC_BLOCK).map_err(flac_error)?, Context::new(bits as usize, channels)),
            pending: Vec::with_capacity(FLAC_BLOCK * channels * 2),
            channels,
            quant: Quantizer::new(bits, dither),
        })
    }

    fn encode_block(&mut self, samples: &[i32]) -> Result<(), MediaError> {
        self.buf.fill_interleaved(samples).map_err(flac_error)?;
        let number = self.buf.1.current_frame_number().unwrap_or(0);
        let frame = flacenc::encode_fixed_size_frame(&self.config, &self.buf.0, number, self.header.stream_info()).map_err(flac_error)?;
        self.header.stream_info_mut().update_frame_info(&frame);
        let mut sink = ByteSink::new();
        frame.write(&mut sink).map_err(flac_error)?;
        self.out.write_all(sink.as_slice()).map_err(io)
    }
}

impl Sink for FlacSink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        for &x in samples {
            let v = self.quant.convert(x);
            self.pending.push(v);
        }
        let block = FLAC_BLOCK * self.channels;
        while self.pending.len() >= block {
            let rest = self.pending.split_off(block);
            let full = std::mem::replace(&mut self.pending, rest);
            self.encode_block(&full)?;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), MediaError> {
        if !self.pending.is_empty() {
            let last = std::mem::take(&mut self.pending);
            self.encode_block(&last)?;
        }
        let md5 = self.buf.1.md5_digest();
        let total = self.buf.1.total_samples();
        let info = self.header.stream_info_mut();
        info.set_md5_digest(&md5);
        info.set_total_samples(total);
        let header = stream_bytes(&self.header)?;
        let mut file = self.out.into_inner().map_err(|e| io(e.into_error()))?;
        // Same length as the placeholder written first; now with sizes, length and checksum.
        file.seek(SeekFrom::Start(0)).map_err(io)?;
        file.write_all(&header).map_err(io)?;
        file.sync_all().map_err(io)
    }
}

// ---------------------------------------------------------------- MP3 / AAC

pub struct LossySink {
    writer: MfWriter,
    quant: Quantizer,
}

impl LossySink {
    pub fn create(target: &Path, format: MfFormat, rate: u32, channels: u16, kbps: u32) -> Result<LossySink, MediaError> {
        Ok(LossySink { writer: MfWriter::create(target, format, rate, channels, kbps)?, quant: Quantizer::new(16, true) })
    }
}

impl Sink for LossySink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        let pcm: Vec<i16> = samples.iter().map(|&x| self.quant.convert(x) as i16).collect();
        self.writer.write(&pcm)
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        self.writer.finish()
    }
}

// ---------------------------------------------------------------- Opus

/// 20 ms at 48 kHz.
const OPUS_FRAME: usize = 960;

pub struct OpusSink {
    out: ogg::PacketWriter<'static, BufWriter<File>>,
    encoder: opus::Encoder,
    channels: usize,
    serial: u32,
    pre_skip: u64,
    pending: Vec<f32>,
    /// The last encoded packet, held back so the final one can end the stream.
    held: Option<(Vec<u8>, u64)>,
    /// Real (not padding) frames encoded so far.
    frames: u64,
}

fn opus_error(e: impl std::fmt::Display) -> MediaError {
    MediaError::Io(format!("Opus encoding failed: {e}"))
}

impl OpusSink {
    /// 48 kHz, 1 or 2 channels at `kbps` in all. `source_rate` is recorded in the header for
    /// players that show it.
    pub fn create(target: &Path, channels: u16, source_rate: u32, kbps: u32) -> Result<OpusSink, MediaError> {
        let ch = if channels == 1 { opus::Channels::Mono } else { opus::Channels::Stereo };
        let mut encoder = opus::Encoder::new(48_000, ch, opus::Application::Audio).map_err(opus_error)?;
        encoder.set_bitrate(opus::Bitrate::Bits(kbps as i32 * 1000)).map_err(opus_error)?;
        encoder.set_complexity(10).map_err(opus_error)?;
        encoder.set_vbr(true).map_err(opus_error)?;
        let pre_skip = encoder.get_lookahead().map_err(opus_error)?.max(0) as u64;
        let serial = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(1);
        let mut out = ogg::PacketWriter::new(BufWriter::new(File::create(target).map_err(io)?));
        let mut head = b"OpusHead".to_vec();
        head.push(1);
        head.push(channels as u8);
        head.extend_from_slice(&(pre_skip as u16).to_le_bytes());
        head.extend_from_slice(&source_rate.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes());
        head.push(0);
        out.write_packet(head, serial, ogg::PacketWriteEndInfo::EndPage, 0).map_err(io)?;
        let vendor = b"Lumen";
        let mut tags = b"OpusTags".to_vec();
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes());
        out.write_packet(tags, serial, ogg::PacketWriteEndInfo::EndPage, 0).map_err(io)?;
        Ok(OpusSink { out, encoder, channels: channels as usize, serial, pre_skip, pending: Vec::new(), held: None, frames: 0 })
    }

    fn encode(&mut self, frame: &[f32], real: u64) -> Result<(), MediaError> {
        let packet = self.encoder.encode_vec_float(frame, 4000).map_err(opus_error)?;
        if let Some((p, granule)) = self.held.take() {
            self.out.write_packet(p, self.serial, ogg::PacketWriteEndInfo::NormalPacket, granule).map_err(io)?;
        }
        self.frames += real;
        self.held = Some((packet, self.pre_skip + self.frames));
        Ok(())
    }
}

impl Sink for OpusSink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        self.pending.extend_from_slice(samples);
        let n = OPUS_FRAME * self.channels;
        while self.pending.len() >= n {
            let rest = self.pending.split_off(n);
            let frame = std::mem::replace(&mut self.pending, rest);
            self.encode(&frame, OPUS_FRAME as u64)?;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), MediaError> {
        // The encoder's look-ahead still holds the last 'pre_skip' samples: push silence through.
        let real = (self.pending.len() / self.channels) as u64;
        let mut tail = std::mem::take(&mut self.pending);
        tail.resize(OPUS_FRAME * self.channels, 0.0);
        self.encode(&tail, real)?;
        let mut flush = (self.pre_skip as usize).div_ceil(OPUS_FRAME);
        while flush > 0 {
            self.encode(&vec![0.0; OPUS_FRAME * self.channels], 0)?;
            flush -= 1;
        }
        if let Some((p, granule)) = self.held.take() {
            self.out.write_packet(p, self.serial, ogg::PacketWriteEndInfo::EndStream, granule).map_err(io)?;
        }
        let mut file = self.out.into_inner().into_inner().map_err(|e| io(e.into_error()))?;
        file.flush().map_err(io)?;
        file.sync_all().map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizer_is_exact_without_dither_and_clamps() {
        let mut q = Quantizer::new(16, false);
        for v in [-32768i32, -1, 0, 1, 12345, 32767] {
            assert_eq!(q.convert(v as f32 / 32768.0), v);
        }
        assert_eq!(q.convert(2.0), 32767);
        assert_eq!(q.convert(-2.0), -32768);
        let mut q24 = Quantizer::new(24, false);
        assert_eq!(q24.convert(-4_000_000.0 / 8_388_608.0), -4_000_000);
        let mut d = Quantizer::new(16, true);
        let v = d.convert(0.5);
        assert!((16383..=16385).contains(&v), "{v}");
    }

    #[test]
    fn wav_header_sizes() {
        let h = wav_header(44_100, 2, WavSamples::Int16, 400, 0);
        assert_eq!(&h[..4], b"RIFF");
        assert_eq!(h.len(), 44);
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 36 + 400);
        assert_eq!(u16::from_le_bytes(h[20..22].try_into().unwrap()), 1);
        let x = wav_header(96_000, 2, WavSamples::Int24, 0, 0);
        assert_eq!(x.len(), 68);
        assert_eq!(u16::from_le_bytes(x[20..22].try_into().unwrap()), 0xFFFE);
    }
}
