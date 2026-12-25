//! An Opus decoder (libopus) for Symphonia, which reads Ogg, WebM and Matroska but has no Opus
//! decoder of its own.

use std::sync::OnceLock;

use symphonia::core::audio::{AsAudioBufferRef, AudioBuffer, AudioBufferRef, Channels, Signal, SignalSpec};
use symphonia::core::codecs::{
    CodecDescriptor, CodecParameters, CodecRegistry, Decoder, DecoderOptions, FinalizeResult, CODEC_TYPE_OPUS,
};
use symphonia::core::errors::{decode_error, unsupported_error, Result};
use symphonia::core::formats::Packet;
use symphonia::core::support_codec;

/// The longest Opus packet: 120 ms at 48 kHz.
const MAX_FRAMES: usize = 5760;

pub struct OpusDecoder {
    params: CodecParameters,
    decoder: opus::Decoder,
    channels: usize,
    buf: AudioBuffer<f32>,
    scratch: Vec<f32>,
}

// libopus decoder state is plain memory, used by one thread at a time.
unsafe impl Sync for OpusDecoder {}

impl Decoder for OpusDecoder {
    fn try_new(params: &CodecParameters, _options: &DecoderOptions) -> Result<Self> {
        let layout = params.channels.unwrap_or(Channels::FRONT_LEFT | Channels::FRONT_RIGHT);
        let channels = layout.count();
        let ch = match channels {
            1 => opus::Channels::Mono,
            2 => opus::Channels::Stereo,
            _ => return unsupported_error("opus: more than two channels"),
        };
        let decoder = opus::Decoder::new(48_000, ch).map_err(|_| symphonia::core::errors::Error::Unsupported("opus decoder"))?;
        Ok(OpusDecoder {
            params: params.clone(),
            decoder,
            channels,
            buf: AudioBuffer::new(MAX_FRAMES as u64, SignalSpec::new(48_000, layout)),
            scratch: vec![0.0; MAX_FRAMES * channels],
        })
    }

    fn supported_codecs() -> &'static [CodecDescriptor] {
        &[support_codec!(CODEC_TYPE_OPUS, "opus", "Opus")]
    }

    fn reset(&mut self) {
        if let Err(e) = self.decoder.reset_state() {
            eprintln!("lumen: opus reset failed: {e}");
        }
    }

    fn codec_params(&self) -> &CodecParameters {
        &self.params
    }

    fn decode(&mut self, packet: &Packet) -> Result<AudioBufferRef<'_>> {
        let n = match self.decoder.decode_float(&packet.data, &mut self.scratch, false) {
            Ok(n) => n,
            Err(_) => return decode_error("opus: damaged packet"),
        };
        self.buf.clear();
        self.buf.render_reserved(Some(n));
        for c in 0..self.channels {
            let plane = self.buf.chan_mut(c);
            for (i, v) in plane.iter_mut().enumerate().take(n) {
                *v = self.scratch[i * self.channels + c];
            }
        }
        // Encoder delay (pre-skip) and end padding, as the container reports them.
        self.buf.trim(packet.trim_start() as usize, packet.trim_end() as usize);
        Ok(self.buf.as_audio_buffer_ref())
    }

    fn finalize(&mut self) -> FinalizeResult {
        Default::default()
    }

    fn last_decoded(&self) -> AudioBufferRef<'_> {
        self.buf.as_audio_buffer_ref()
    }
}

/// Symphonia's codecs plus Opus.
pub fn codecs() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut r = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut r);
        r.register_all::<OpusDecoder>();
        r
    })
}
