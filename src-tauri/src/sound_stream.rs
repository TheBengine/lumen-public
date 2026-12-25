//! Lossless film sound (TrueHD, DTS-HD MA, ...) that plays at once. A two-hour track takes a
//! minute or more to decode from end to end, so the player is not made to wait for that: the route
//! serves the track as one WAV file of known length whose bytes are made when they are asked for.
//! PCM has a fixed size per second, so any byte range is a time range, and a seek in the player is
//! one range request that can be answered from that moment of the film.
//!
//! Where the bytes come from:
//! - the *store*: the part of the track decoded so far, counted from its start, kept on disk as
//!   FLAC frames in one `.lsnd` file per track (resumed next time, pruned like any sidecar);
//! - a *run*: an ffmpeg that decodes from the moment asked for (`-ss`), for a part the store does
//!   not hold yet. It is paced by the player and nothing of it is kept.
//!
//! The *fill* decodes the track once from where the store ends to the track's end, in the
//! background, while the film plays. Only that one linear decode is stored, so the stored samples
//! are exactly those of a whole decode: a run started by a seek is cut at a timestamp, which in
//! Matroska is rounded to a millisecond, and its samples may sit that far from where they belong.
//! (A fill that resumes after the store's end lines itself up on the stored samples first.)
//! Of Tauri only the http types of the route's answer (`respond`) are used.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::fs::FileExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_FLAC};
use symphonia::core::formats::Packet;
use tauri::http;

use crate::error::MediaError;
use crate::ffmpeg::{PcmPlan, SoundPlan};

/// Extension of a store file.
pub const EXT: &str = "lsnd";
/// Frames per stored block (one FLAC frame).
pub const BLOCK: usize = 4096;
/// The most one response holds (as for files, see `protocol`).
const MAX_CHUNK: u64 = 4 * 1024 * 1024;
/// How far past the last answered byte a run decodes before it waits for the player.
const AHEAD: u64 = 8 * 1024 * 1024;
/// Bytes a run keeps before the last answered byte (a request asked again, a short step back).
const BACK: u64 = 1024 * 1024;
/// A request is answered once this much is decoded (or all it asked for): sound starts sooner
/// than with a full chunk, and the player asks for the next part right away.
const READY: usize = 256 * 1024;
/// Runs kept per track: the newest positions asked for (a second pane, the start and a resume point).
const RUNS: usize = 3;
/// A run nobody asked to prepare (a late request after the viewer left) ends after this long unused.
const IDLE: Duration = Duration::from_secs(30);
/// The longest a request waits for decoded sound.
const WAIT: Duration = Duration::from_secs(20);
/// How long a request just past the store's end waits for the fill to get there.
const FILL_WAIT: Duration = Duration::from_secs(3);
/// The store's index is saved this often while it grows.
const CHECKPOINT: Duration = Duration::from_secs(2);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cancelled() -> MediaError {
    MediaError::Io("cancelled".to_string())
}

// ---------------------------------------------------------------------------------------------
// The WAV the player sees
// ---------------------------------------------------------------------------------------------

/// The PCM of a track: what the WAV header says and what a stored block holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    /// 16 or 24.
    pub bits: u16,
    /// WAVEFORMATEXTENSIBLE speaker mask (0: unknown).
    pub mask: u32,
}

impl Format {
    pub fn of(p: &PcmPlan) -> Format {
        Format { rate: p.rate, channels: p.channels, bits: p.bits, mask: p.mask }
    }

    pub fn sample_bytes(&self) -> usize {
        self.bits as usize / 8
    }

    pub fn frame_bytes(&self) -> usize {
        self.channels as usize * self.sample_bytes()
    }
}

/// KSDATAFORMAT_SUBTYPE_PCM.
const SUBTYPE_PCM: [u8; 16] = [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71];

/// The header of a WAV file with `frames` frames: WAVE_FORMAT_EXTENSIBLE (every channel count and
/// 24 bits are allowed, the speaker mask says which channel is which), and RF64 (EBU Tech 3306)
/// when the data passes RIFF's 4 GB (two hours of 5.1 at 24 bits are 6 GB).
pub fn wav_header(f: &Format, frames: u64) -> Vec<u8> {
    let frame = f.frame_bytes() as u64;
    let data = frames * frame;
    let mut fmt = Vec::with_capacity(48);
    fmt.extend_from_slice(b"fmt ");
    fmt.extend_from_slice(&40u32.to_le_bytes());
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&f.channels.to_le_bytes());
    fmt.extend_from_slice(&f.rate.to_le_bytes());
    fmt.extend_from_slice(&((f.rate as u64 * frame).min(u32::MAX as u64) as u32).to_le_bytes());
    fmt.extend_from_slice(&(frame as u16).to_le_bytes());
    fmt.extend_from_slice(&f.bits.to_le_bytes());
    fmt.extend_from_slice(&22u16.to_le_bytes());
    fmt.extend_from_slice(&f.bits.to_le_bytes());
    fmt.extend_from_slice(&f.mask.to_le_bytes());
    fmt.extend_from_slice(&SUBTYPE_PCM);
    let mut h = Vec::with_capacity(104);
    if data + 60 <= u32::MAX as u64 {
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&((data + 60) as u32).to_le_bytes());
        h.extend_from_slice(b"WAVE");
        h.extend_from_slice(&fmt);
        h.extend_from_slice(b"data");
        h.extend_from_slice(&(data as u32).to_le_bytes());
    } else {
        h.extend_from_slice(b"RF64");
        h.extend_from_slice(&u32::MAX.to_le_bytes());
        h.extend_from_slice(b"WAVE");
        h.extend_from_slice(b"ds64");
        h.extend_from_slice(&28u32.to_le_bytes());
        h.extend_from_slice(&(data + 96).to_le_bytes());
        h.extend_from_slice(&data.to_le_bytes());
        h.extend_from_slice(&frames.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes());
        h.extend_from_slice(&fmt);
        h.extend_from_slice(b"data");
        h.extend_from_slice(&u32::MAX.to_le_bytes());
    }
    h
}

// ---------------------------------------------------------------------------------------------
// Stored blocks: one FLAC frame each
// ---------------------------------------------------------------------------------------------

const fn crc_table<const N: usize>(poly: u32, width: u32) -> [u16; N] {
    let mut table = [0u16; N];
    let top = 1u32 << (width - 1);
    let mut i = 0;
    while i < N {
        let mut crc = (i as u32) << (width - 8);
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & top != 0 { (crc << 1) ^ poly } else { crc << 1 };
            bit += 1;
        }
        table[i] = (crc & ((1u32 << width) - 1)) as u16;
        i += 1;
    }
    table
}

const CRC8: [u16; 256] = crc_table(0x07, 8);
const CRC16: [u16; 256] = crc_table(0x8005, 16);

/// FLAC's header checksum: CRC-8, polynomial 0x07.
fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |crc, b| CRC8[(crc ^ b) as usize] as u8)
}

/// FLAC's frame checksum: CRC-16, polynomial 0x8005, over everything before it.
fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |crc, b| (crc << 8) ^ CRC16[((crc >> 8) as u8 ^ b) as usize])
}

/// Bits, most significant first.
struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    held: u32,
}

impl BitWriter {
    /// The low `count` (at most 32) bits of `value`.
    #[inline]
    fn put(&mut self, value: u32, count: u32) {
        let mask = if count == 32 { u32::MAX } else { (1u32 << count) - 1 };
        self.acc = (self.acc << count) | (value & mask) as u64;
        self.held += count;
        while self.held >= 8 {
            self.held -= 8;
            self.out.push((self.acc >> self.held) as u8);
        }
    }

    /// `zeros` zero bits, then a one.
    #[inline]
    fn unary(&mut self, mut zeros: u32) {
        while zeros >= 32 {
            self.put(0, 32);
            zeros -= 32;
        }
        self.put(1, zeros + 1);
    }

    fn align(&mut self) {
        if self.held > 0 {
            self.put(0, 8 - self.held);
        }
    }
}

/// Partitions of a subframe's residual: eight where the block allows, each with its own parameter.
const PARTITION_ORDER: u32 = 3;
/// The largest Rice parameter (5-bit parameters; 31 is the escape code, which is not used).
const MAX_RICE: u32 = 30;

/// The Rice parameter that codes `folded` in the fewest bits, and those bits.
fn rice_parameter(folded: &[u32]) -> (u32, u64) {
    let n = folded.len() as u64;
    let sum: u64 = folded.iter().map(|u| *u as u64).sum();
    // Near log2 of the mean; the neighbours are tried too.
    let guess = (64 - (sum / n.max(1)).leading_zeros()).min(MAX_RICE);
    let cost = |k: u32| n * (k as u64 + 1) + folded.iter().map(|u| (*u >> k) as u64).sum::<u64>();
    (guess.saturating_sub(1)..=(guess + 1).min(MAX_RICE)).map(|k| (k, cost(k))).min_by_key(|c| c.1).expect("at least one parameter")
}

/// Turns PCM into FLAC frames a FLAC decoder reads (one frame per block, every channel coded by
/// itself): constant and verbatim subframes, and the fixed predictors with Rice-coded residuals.
/// No LPC search: it codes two-hour 7.1 tracks many times faster than they decode, on any build,
/// for a few percent more bytes. A block of loud noise costs its PCM size, never more.
struct BlockEncoder {
    format: Format,
    samples: Vec<i32>,
    folded: Vec<u32>,
}

impl BlockEncoder {
    fn new(f: &Format) -> Result<BlockEncoder, MediaError> {
        if !matches!(f.bits, 16 | 24) || !(1..=8).contains(&f.channels) {
            return Err(MediaError::Unsupported(format!("{} channels at {} bits can't be stored", f.channels, f.bits)));
        }
        Ok(BlockEncoder { format: *f, samples: Vec::with_capacity(BLOCK), folded: Vec::with_capacity(BLOCK) })
    }

    /// One FLAC frame of 1 to [`BLOCK`] frames of little-endian PCM.
    fn encode(&mut self, pcm: &[u8]) -> Result<Vec<u8>, MediaError> {
        let (channels, bytes) = (self.format.channels as usize, self.format.sample_bytes());
        let frames = pcm.len() / (channels * bytes);
        if frames == 0 || frames > BLOCK || pcm.len() != frames * channels * bytes {
            return Err(MediaError::Io(format!("a block of {} bytes can't be stored", pcm.len())));
        }
        let mut w = BitWriter { out: Vec::with_capacity(pcm.len() / 2 + 64), acc: 0, held: 0 };
        // Frame header: sync, fixed block size; the block size (4096, or 16 bits that say it), the
        // rate as in the stream's header; the channels, each by itself; the sample size; frame 0.
        w.put(0xFFF8, 16);
        w.put(if frames == BLOCK { 0b1100 } else { 0b0111 }, 4);
        w.put(0, 4);
        w.put(channels as u32 - 1, 4);
        w.put(if self.format.bits == 16 { 0b100 } else { 0b110 }, 3);
        w.put(0, 1);
        w.put(0, 8);
        if frames != BLOCK {
            w.put(frames as u32 - 1, 16);
        }
        let check = crc8(&w.out);
        w.put(check as u32, 8);
        let shift = 32 - self.format.bits as u32;
        for c in 0..channels {
            self.samples.clear();
            self.samples.extend(pcm.chunks_exact(bytes).skip(c).step_by(channels).map(|b| {
                let mut le = [0u8; 4];
                le[..bytes].copy_from_slice(b);
                (i32::from_le_bytes(le) << shift) >> shift
            }));
            self.subframe(&mut w);
        }
        w.align();
        let check = crc16(&w.out);
        w.out.extend_from_slice(&check.to_be_bytes());
        Ok(w.out)
    }

    /// One channel of the block (`self.samples`).
    fn subframe(&mut self, w: &mut BitWriter) {
        let s = &mut self.samples;
        let n = s.len();
        let mut bits = self.format.bits as u32;
        // A zero bit, the kind of subframe (6 bits), whether low bits are left out.
        if s.iter().all(|v| *v == s[0]) {
            w.put(0b0000_0000, 8);
            w.put(s[0] as u32, bits);
            return;
        }
        // Low bits that are zero in every sample (16-bit sound in a 24-bit track) are left out.
        let wasted = s.iter().fold(0, |all, v| all | v).trailing_zeros();
        if wasted > 0 {
            s.iter_mut().for_each(|v| *v >>= wasted);
            bits -= wasted;
        }
        let kind = |w: &mut BitWriter, kind: u32| {
            w.put((kind << 1) | (wasted > 0) as u32, 8);
            if wasted > 0 {
                w.unary(wasted - 1);
            }
        };
        let verbatim = n as u64 * bits as u64;
        // The fixed predictor (order 0 to 4) with the smallest residual.
        let mut best = None;
        if n > 4 << PARTITION_ORDER {
            let mut sums = [0u64; 5];
            for i in 4..n {
                let (a, b, c, d, e) = (s[i] as i64, s[i - 1] as i64, s[i - 2] as i64, s[i - 3] as i64, s[i - 4] as i64);
                sums[0] += a.unsigned_abs();
                sums[1] += (a - b).unsigned_abs();
                sums[2] += (a - 2 * b + c).unsigned_abs();
                sums[3] += (a - 3 * b + 3 * c - d).unsigned_abs();
                sums[4] += (a - 4 * b + 6 * c - 4 * d + e).unsigned_abs();
            }
            let order = (0..5).min_by_key(|o| sums[*o]).expect("five orders");
            self.folded.clear();
            self.folded.extend((order..n).map(|i| {
                let at = |back: usize| s[i - back] as i64;
                let r = match order {
                    0 => at(0),
                    1 => at(0) - at(1),
                    2 => at(0) - 2 * at(1) + at(2),
                    3 => at(0) - 3 * at(1) + 3 * at(2) - at(3),
                    _ => at(0) - 4 * at(1) + 6 * at(2) - 4 * at(3) + at(4),
                };
                // Zigzag: 0, -1, 1, -2, ... as 0, 1, 2, 3, ... (24-bit sound stays far inside 32 bits).
                ((r << 1) ^ (r >> 63)) as u32
            }));
            // Partitions of equal length; the first is short by the warm-up samples.
            let partition_order = if n.is_multiple_of(1 << PARTITION_ORDER) { PARTITION_ORDER } else { 0 };
            let len = n >> partition_order;
            let mut parameters = [(0u32, 0u64); 1 << PARTITION_ORDER];
            let mut total = order as u64 * bits as u64 + 6;
            let mut from = 0;
            for (p, slot) in parameters.iter_mut().enumerate().take(1 << partition_order) {
                let to = (p + 1) * len - order;
                *slot = rice_parameter(&self.folded[from..to]);
                total += 5 + slot.1;
                from = to;
            }
            if total < verbatim {
                best = Some((order, partition_order, parameters));
            }
        }
        let Some((order, partition_order, parameters)) = best else {
            kind(w, 0b000001);
            s.iter().for_each(|v| w.put(*v as u32, bits));
            return;
        };
        kind(w, 0b001000 | order as u32);
        s[..order].iter().for_each(|v| w.put(*v as u32, bits));
        // Rice coding with 5-bit parameters, then the partition order.
        w.put(0b01, 2);
        w.put(partition_order, 4);
        let len = n >> partition_order;
        let mut from = 0;
        for (p, (k, _)) in parameters.iter().enumerate().take(1 << partition_order) {
            let to = (p + 1) * len - order;
            w.put(*k, 5);
            for u in &self.folded[from..to] {
                w.unary(u >> k);
                if *k > 0 {
                    w.put(*u, *k);
                }
            }
            from = to;
        }
    }
}

/// Encodes `blocks` in order, shared out over the encoders (one thread each).
fn encode_blocks(encoders: &mut [BlockEncoder], blocks: &[&[u8]]) -> Result<Vec<Vec<u8>>, MediaError> {
    if blocks.is_empty() {
        return Ok(Vec::new());
    }
    let share = blocks.len().div_ceil(encoders.len().max(1));
    let parts: Vec<Result<Vec<Vec<u8>>, MediaError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = encoders
            .iter_mut()
            .zip(blocks.chunks(share))
            .map(|(enc, part)| scope.spawn(move || part.iter().map(|pcm| enc.encode(pcm)).collect::<Result<Vec<_>, _>>()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(MediaError::Io("a FLAC encoder thread panicked".into())))).collect()
    });
    let mut out = Vec::with_capacity(blocks.len());
    for part in parts {
        out.extend(part?);
    }
    Ok(out)
}

/// Turns stored FLAC frames back into PCM.
struct BlockDecoder {
    decoder: symphonia::default::codecs::FlacDecoder,
    format: Format,
}

impl BlockDecoder {
    fn new(f: &Format) -> Result<BlockDecoder, MediaError> {
        // A STREAMINFO block: block sizes, frame sizes (unknown), rate / channels / bits, length
        // (unknown) and no checksum.
        let mut info = Vec::with_capacity(34);
        info.extend_from_slice(&(BLOCK as u16).to_be_bytes());
        info.extend_from_slice(&(BLOCK as u16).to_be_bytes());
        info.extend_from_slice(&[0; 6]);
        let packed: u64 = ((f.rate as u64) << 44) | ((f.channels as u64 - 1) << 41) | ((f.bits as u64 - 1) << 36);
        info.extend_from_slice(&packed.to_be_bytes());
        info.extend_from_slice(&[0; 16]);
        let mut params = CodecParameters::new();
        params.for_codec(CODEC_TYPE_FLAC).with_extra_data(info.into_boxed_slice());
        let decoder = symphonia::default::codecs::FlacDecoder::try_new(&params, &DecoderOptions::default())
            .map_err(|e| MediaError::Decode(format!("the stored sound can't be read: {e}")))?;
        Ok(BlockDecoder { decoder, format: *f })
    }

    /// Appends the PCM of one stored frame to `out`; returns its frames. A frame that was damaged
    /// on disk is an error, never noise.
    fn decode(&mut self, frame: &[u8], out: &mut Vec<u8>) -> Result<usize, MediaError> {
        let damaged = || MediaError::Decode("the stored sound is damaged".to_string());
        if frame.len() < 4 || crc16(&frame[..frame.len() - 2]) != u16::from_be_bytes([frame[frame.len() - 2], frame[frame.len() - 1]]) {
            return Err(damaged());
        }
        let decoded = self.decoder.decode(&Packet::new_from_slice(0, 0, 0, frame)).map_err(|_| damaged())?;
        let AudioBufferRef::S32(buf) = decoded else { return Err(damaged()) };
        let (frames, channels) = (buf.frames(), self.format.channels as usize);
        if buf.spec().channels.count() != channels || frames > BLOCK {
            return Err(damaged());
        }
        // The decoder shifts every sample up to 32 bits.
        let bytes = self.format.sample_bytes();
        let planes: Vec<&[i32]> = (0..channels).map(|c| buf.chan(c)).collect();
        out.reserve(frames * channels * bytes);
        for i in 0..frames {
            for plane in &planes {
                out.extend_from_slice(&plane[i].to_le_bytes()[4 - bytes..]);
            }
        }
        Ok(frames)
    }
}

// ---------------------------------------------------------------------------------------------
// The store: the start of a track, as far as it has been decoded
// ---------------------------------------------------------------------------------------------

const MAGIC: &[u8; 8] = b"LUMENSND";
const STORE_VERSION: u32 = 1;
/// The header's size; the index (one end offset per block) follows, then the blocks.
const HEADER_BYTES: u64 = 64;

fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        match file.seek_write(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf = &buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

struct StoreState {
    /// Where each stored block ends in the file.
    ends: Vec<u64>,
    /// Blocks whose index entries are on disk.
    saved: usize,
    /// The whole track is stored: its frames.
    done: Option<u64>,
}

/// One track's decoded start on disk: a header, an index with room for every block of the track,
/// then the blocks in order. A block counts only once its index entry is written, which happens
/// after the block itself is flushed, so a crash loses the last seconds of work and nothing else.
pub struct Store {
    path: PathBuf,
    reader: File,
    writer: File,
    format: Format,
    capacity: usize,
    data_start: u64,
    state: Mutex<StoreState>,
    grown: Condvar,
    /// The file can't be trusted or continued: it is removed when the track is let go of.
    broken: AtomicBool,
}

impl Store {
    fn header(format: &Format, total: u64, capacity: usize, done: Option<u64>) -> [u8; HEADER_BYTES as usize] {
        let mut h = [0u8; HEADER_BYTES as usize];
        h[..8].copy_from_slice(MAGIC);
        h[8..12].copy_from_slice(&STORE_VERSION.to_le_bytes());
        h[12..16].copy_from_slice(&format.rate.to_le_bytes());
        h[16..18].copy_from_slice(&format.channels.to_le_bytes());
        h[18..20].copy_from_slice(&format.bits.to_le_bytes());
        h[20..24].copy_from_slice(&format.mask.to_le_bytes());
        h[24..28].copy_from_slice(&(BLOCK as u32).to_le_bytes());
        h[28..36].copy_from_slice(&total.to_le_bytes());
        h[36..44].copy_from_slice(&(capacity as u64).to_le_bytes());
        h[44] = done.is_some() as u8;
        h[48..56].copy_from_slice(&done.unwrap_or(0).to_le_bytes());
        h
    }

    /// Opens the store of a track of `total` frames at `path`, going on from what a previous run
    /// left there. A file of another shape (another format version, a changed plan) is started
    /// over. With `create` off, a missing or unusable file is `None` and nothing is written.
    pub fn open(path: &Path, format: Format, total: u64, create: bool) -> std::io::Result<Option<Store>> {
        let capacity = total.div_ceil(BLOCK as u64) as usize;
        let data_start = HEADER_BYTES + capacity as u64 * 8;
        let writer = match File::options().read(true).write(true).create(create).truncate(false).open(path) {
            Ok(f) => f,
            Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let reader = File::open(path)?;
        let len = writer.metadata()?.len();
        let mut state = StoreState { ends: Vec::new(), saved: 0, done: None };
        let mut head = [0u8; HEADER_BYTES as usize];
        let usable = len >= data_start && read_exact_at(&reader, &mut head, 0).is_ok() && {
            let mut expected = Store::header(&format, total, capacity, None);
            // The two fields a finished store differs in.
            expected[44..56].copy_from_slice(&head[44..56]);
            head == expected
        };
        if usable {
            let mut index = vec![0u8; capacity * 8];
            read_exact_at(&reader, &mut index, HEADER_BYTES)?;
            let mut end = data_start;
            for entry in index.chunks_exact(8) {
                let next = u64::from_le_bytes(entry.try_into().expect("8 bytes"));
                if next <= end || next > len {
                    break;
                }
                state.ends.push(next);
                end = next;
            }
            state.saved = state.ends.len();
            let stored = u64::from_le_bytes(head[48..56].try_into().expect("8 bytes"));
            if head[44] == 1 && stored.div_ceil(BLOCK as u64) as usize == state.ends.len() {
                state.done = Some(stored);
            } else if create {
                // Entries and blocks after the last whole one (a crash, a cancelled write) go.
                let stale = &index[state.saved * 8..];
                if stale.iter().any(|b| *b != 0) {
                    write_all_at(&writer, &vec![0u8; stale.len()], HEADER_BYTES + state.saved as u64 * 8)?;
                }
                if head[44] != 0 {
                    write_all_at(&writer, &Store::header(&format, total, capacity, None), 0)?;
                }
                writer.set_len(end)?;
            }
        } else if create {
            writer.set_len(0)?;
            writer.set_len(data_start)?;
            write_all_at(&writer, &Store::header(&format, total, capacity, None), 0)?;
        } else {
            return Ok(None);
        }
        Ok(Some(Store { path: path.to_path_buf(), reader, writer, format, capacity, data_start, state: Mutex::new(state), grown: Condvar::new(), broken: AtomicBool::new(false) }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Frames stored, counted from the track's start.
    pub fn frames(&self) -> u64 {
        let s = lock(&self.state);
        s.done.unwrap_or(s.ends.len() as u64 * BLOCK as u64)
    }

    pub fn is_complete(&self) -> bool {
        lock(&self.state).done.is_some()
    }

    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    fn mark_broken(&self) {
        self.broken.store(true, Ordering::Relaxed);
        self.grown.notify_all();
    }

    /// Waits until `frames` frames are stored, the store is complete, or `timeout` passed or
    /// `gone` says the fill stopped; true when the frames are there.
    fn wait_for(&self, frames: u64, timeout: Duration, gone: &dyn Fn() -> bool) -> bool {
        let until = Instant::now() + timeout;
        let mut s = lock(&self.state);
        loop {
            if s.ends.len() as u64 * BLOCK as u64 >= frames || s.done.is_some() {
                return s.done.is_none_or(|d| d >= frames);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || gone() || self.is_broken() {
                return false;
            }
            s = self.grown.wait_timeout(s, left.min(Duration::from_millis(100))).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Writes `blocks` after the stored ones; returns where each ends in the file.
    fn write_blocks(&self, blocks: &[Vec<u8>]) -> std::io::Result<Vec<u64>> {
        let (mut end, count, done) = {
            let s = lock(&self.state);
            (s.ends.last().copied().unwrap_or(self.data_start), s.ends.len(), s.done.is_some())
        };
        if done || count + blocks.len() > self.capacity {
            return Err(std::io::Error::other("more blocks than the track has"));
        }
        write_all_at(&self.writer, &blocks.concat(), end)?;
        Ok(blocks
            .iter()
            .map(|b| {
                end += b.len() as u64;
                end
            })
            .collect())
    }

    /// Adds the next blocks (encoded frames of [`BLOCK`] frames each; the track's last blocks go
    /// to [`finish`](Self::finish)). Only the fill calls this.
    fn append(&self, blocks: &[Vec<u8>]) -> std::io::Result<()> {
        let ends = self.write_blocks(blocks)?;
        lock(&self.state).ends.extend(ends);
        self.grown.notify_all();
        Ok(())
    }

    /// Makes the blocks added so far last: flushes them, then writes their index entries.
    fn checkpoint(&self) -> std::io::Result<()> {
        let (from, entries) = {
            let s = lock(&self.state);
            (s.saved, s.ends[s.saved..].iter().flat_map(|e| e.to_le_bytes()).collect::<Vec<u8>>())
        };
        if entries.is_empty() {
            return Ok(());
        }
        self.writer.sync_data()?;
        write_all_at(&self.writer, &entries, HEADER_BYTES + from as u64 * 8)?;
        lock(&self.state).saved = from + entries.len() / 8;
        Ok(())
    }

    /// Adds the track's last blocks (the very last may be short) and marks the store complete: the
    /// track ended after `frames` frames. Readers see the last blocks and the track's real length
    /// at once, never a short block counted as a whole one. On disk the length is written before
    /// the last blocks' index entries, so a crash in between leaves a store of whole blocks.
    fn finish(&self, blocks: &[Vec<u8>], frames: u64) -> std::io::Result<()> {
        let ends = self.write_blocks(blocks)?;
        self.checkpoint()?;
        self.writer.sync_data()?;
        write_all_at(&self.writer, &Store::header(&self.format, 0, 0, Some(frames))[44..56], 44)?;
        let saved = lock(&self.state).saved;
        let entries: Vec<u8> = ends.iter().flat_map(|e| e.to_le_bytes()).collect();
        write_all_at(&self.writer, &entries, HEADER_BYTES + saved as u64 * 8)?;
        self.writer.sync_all()?;
        let mut s = lock(&self.state);
        s.ends.extend(ends);
        s.saved = s.ends.len();
        s.done = Some(frames);
        drop(s);
        self.grown.notify_all();
        Ok(())
    }

    /// Appends `len` bytes of the track's PCM from byte `at` to `out`. All of them must be stored.
    pub fn read(&self, at: u64, len: usize, out: &mut Vec<u8>) -> Result<(), MediaError> {
        if len == 0 {
            return Ok(());
        }
        let block_bytes = (BLOCK * self.format.frame_bytes()) as u64;
        let (first, last) = ((at / block_bytes) as usize, ((at + len as u64 - 1) / block_bytes) as usize);
        let (from, ends) = {
            let s = lock(&self.state);
            if last >= s.ends.len() {
                return Err(MediaError::NotFound("that part of the sound is not stored yet".into()));
            }
            (if first == 0 { self.data_start } else { s.ends[first - 1] }, s.ends[first..=last].to_vec())
        };
        let mut raw = vec![0u8; (ends[ends.len() - 1] - from) as usize];
        read_exact_at(&self.reader, &mut raw, from)?;
        let mut decoder = BlockDecoder::new(&self.format)?;
        let mut pcm = Vec::with_capacity(ends.len() * block_bytes as usize);
        let mut start = from;
        for end in ends {
            decoder.decode(&raw[(start - from) as usize..(end - from) as usize], &mut pcm)?;
            start = end;
        }
        let skip = (at - first as u64 * block_bytes) as usize;
        match pcm.get(skip..skip + len) {
            Some(bytes) => out.extend_from_slice(bytes),
            None => return Err(MediaError::Decode("the stored sound is shorter than its index says".into())),
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Decoders: ffmpeg in the app, a fake in tests
// ---------------------------------------------------------------------------------------------

/// Stops a decoder from another thread; its reads then end.
pub type Stopper = Arc<dyn Fn() + Send + Sync>;

/// A running decode of one track to PCM.
pub trait PcmDecode: Send {
    /// PCM bytes in order; 0 at the end.
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    /// After the end: whether the decoder got to the track's end (`Ok`) or stopped or failed.
    fn finish(&mut self) -> Result<(), MediaError>;
    fn stopper(&self) -> Stopper;
}

/// Starts decodes of planned tracks.
pub trait PcmSource: Send + Sync {
    /// Decodes `plan`'s track from frame `start` of the file's timeline. `background`: the work is
    /// not waited for by the player (the fill), so it runs below normal priority.
    fn decode(&self, plan: &SoundPlan, start: u64, background: bool) -> Result<Box<dyn PcmDecode>, MediaError>;
}

pub struct FfmpegSource;

impl PcmSource for FfmpegSource {
    fn decode(&self, plan: &SoundPlan, start: u64, background: bool) -> Result<Box<dyn PcmDecode>, MediaError> {
        let tools = crate::ffmpeg::require()?;
        let args = crate::ffmpeg::pcm_args(plan, start).ok_or_else(|| MediaError::Unsupported("this sound is not played as PCM".into()))?;
        let mut command = crate::ffmpeg::command(&tools.ffmpeg);
        if background {
            command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        let mut child = command
            .args(["-nostdin", "-hide_banner", "-nostats", "-v", "error"])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| MediaError::Io(format!("could not start ffmpeg: {e}")))?;
        crate::ffmpeg::ends_with_lumen(&child);
        let (Some(out), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
            stop_child(&mut child);
            return Err(MediaError::Io("ffmpeg's output could not be read".into()));
        };
        let errors = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Err(e) = stderr.read_to_end(&mut bytes) {
                eprintln!("lumen: reading ffmpeg errors failed: {e}");
            }
            String::from_utf8_lossy(&bytes).into_owned()
        });
        Ok(Box::new(FfmpegPcm { child: Arc::new(Mutex::new(child)), out: Some(out), errors: Some(errors), stopped: Arc::new(AtomicBool::new(false)) }))
    }
}

fn stop_child(child: &mut Child) {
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

struct FfmpegPcm {
    child: Arc<Mutex<Child>>,
    out: Option<ChildStdout>,
    errors: Option<JoinHandle<String>>,
    stopped: Arc<AtomicBool>,
}

impl PcmDecode for FfmpegPcm {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.out.as_mut() {
            Some(out) => out.read(buf),
            None => Ok(0),
        }
    }

    fn finish(&mut self) -> Result<(), MediaError> {
        self.out = None;
        let status = lock(&self.child).wait().map_err(|e| MediaError::Io(format!("ffmpeg: {e}")))?;
        let errors = self.errors.take().and_then(|h| h.join().ok()).unwrap_or_default();
        if self.stopped.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        if !status.success() {
            return Err(MediaError::Decode(format!("ffmpeg: {}", crate::ffmpeg::last_line(&errors))));
        }
        Ok(())
    }

    fn stopper(&self) -> Stopper {
        let (child, stopped) = (self.child.clone(), self.stopped.clone());
        Arc::new(move || {
            stopped.store(true, Ordering::Relaxed);
            if let Err(e) = lock(&child).kill() {
                if e.kind() != std::io::ErrorKind::InvalidInput {
                    eprintln!("lumen: could not stop ffmpeg: {e}");
                }
            }
        })
    }
}

impl Drop for FfmpegPcm {
    fn drop(&mut self) {
        self.out = None;
        stop_child(&mut lock(&self.child));
        if let Some(h) = self.errors.take() {
            if h.join().is_err() {
                eprintln!("lumen: the ffmpeg error reader panicked");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// A run: a decode from the moment the player asked for
// ---------------------------------------------------------------------------------------------

struct RunState {
    /// Byte of the track's PCM that `buf` starts at.
    base: u64,
    buf: VecDeque<u8>,
    /// Where the last answer ended.
    served: u64,
    /// The decoder ended: at the track's end, or with an error.
    ended: Option<Result<(), MediaError>>,
    stopped: bool,
    used: Instant,
}

enum RunRead {
    Data(Vec<u8>),
    /// The track ended before the byte asked for.
    Ended,
    /// The byte asked for is not near what this run decodes.
    NotHere,
    Failed(MediaError),
}

struct Run {
    /// Decoded from the track's start, so its samples sit exactly where the stored ones do.
    exact: bool,
    state: Mutex<RunState>,
    moved: Condvar,
    stop: Stopper,
}

impl Run {
    /// Starts reading `decoder` (whose output starts `skip` bytes before byte `base`) on a thread
    /// of its own. `idle`: ends itself when not read for that long.
    fn start(decoder: Box<dyn PcmDecode>, base: u64, skip: u64, exact: bool, idle: Option<Duration>) -> std::io::Result<Arc<Run>> {
        let run = Arc::new(Run {
            exact,
            state: Mutex::new(RunState { base, buf: VecDeque::new(), served: base, ended: None, stopped: false, used: Instant::now() }),
            moved: Condvar::new(),
            stop: decoder.stopper(),
        });
        let pump = run.clone();
        std::thread::Builder::new().name("sound-run".into()).spawn(move || pump.pump(decoder, skip, idle))?;
        Ok(run)
    }

    fn pump(&self, mut decoder: Box<dyn PcmDecode>, mut skip: u64, idle: Option<Duration>) {
        let mut chunk = vec![0u8; 256 * 1024];
        loop {
            {
                let mut s = lock(&self.state);
                loop {
                    if s.stopped {
                        return;
                    }
                    if s.base + (s.buf.len() as u64) < s.served + AHEAD {
                        break;
                    }
                    if idle.is_some_and(|limit| s.used.elapsed() > limit) {
                        s.stopped = true;
                        drop(s);
                        self.moved.notify_all();
                        return;
                    }
                    s = self.moved.wait_timeout(s, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
                }
            }
            let read = decoder.read(&mut chunk);
            let mut s = lock(&self.state);
            match read {
                Ok(0) => s.ended = Some(decoder.finish()),
                Ok(n) => {
                    let cut = skip.min(n as u64) as usize;
                    skip -= cut as u64;
                    s.buf.extend(&chunk[cut..n]);
                    let drop_to = s.served.saturating_sub(BACK);
                    if drop_to > s.base {
                        let n = ((drop_to - s.base) as usize).min(s.buf.len());
                        s.buf.drain(..n);
                        s.base += n as u64;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => s.ended = Some(Err(MediaError::Io(format!("reading from the decoder: {e}")))),
            }
            let over = s.ended.is_some();
            drop(s);
            self.moved.notify_all();
            if over {
                return;
            }
        }
    }

    /// Whether the next byte after the last answer is `at`: the player is reading on.
    fn continues_at(&self, at: u64) -> bool {
        let s = lock(&self.state);
        !s.stopped && s.served == at
    }

    /// At most `want` bytes from byte `at`, waiting for the decoder to get there.
    fn read(&self, at: u64, want: usize) -> RunRead {
        let until = Instant::now() + WAIT;
        let mut s = lock(&self.state);
        if s.stopped || at < s.base || at > s.base + s.buf.len() as u64 + AHEAD {
            return RunRead::NotHere;
        }
        // The decoder goes on from here, even before this answer is complete.
        s.served = at;
        s.used = Instant::now();
        self.moved.notify_all();
        loop {
            let have = (s.base + s.buf.len() as u64).saturating_sub(at) as usize;
            if have >= want.min(READY) || s.ended.is_some() {
                if have == 0 {
                    return match &s.ended {
                        Some(Err(e)) => RunRead::Failed(e.clone()),
                        _ => RunRead::Ended,
                    };
                }
                let from = (at - s.base) as usize;
                let n = have.min(want);
                let bytes: Vec<u8> = s.buf.range(from..from + n).copied().collect();
                s.served = at + n as u64;
                s.used = Instant::now();
                drop(s);
                self.moved.notify_all();
                return RunRead::Data(bytes);
            }
            if s.stopped {
                return RunRead::Failed(cancelled());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return RunRead::Failed(MediaError::Io("the sound decoder did not answer in time".into()));
            }
            s = self.moved.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn stop(&self) {
        lock(&self.state).stopped = true;
        (self.stop)();
        self.moved.notify_all();
    }

    fn is_over(&self) -> bool {
        let s = lock(&self.state);
        s.stopped || matches!(s.ended, Some(Err(_)))
    }
}

// ---------------------------------------------------------------------------------------------
// A session: one track being played
// ---------------------------------------------------------------------------------------------

struct FillJob {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

#[derive(Debug, PartialEq)]
pub enum ReadError {
    /// The range starts at or after the WAV's end (its length).
    OutOfRange(u64),
    Failed(MediaError),
}

/// How many frames `head` (a decode that should hold `tail` from frame `expected` on) is late,
/// within `reach` frames either way: the lag nearest to zero at which every byte of `tail` matches.
pub(crate) fn find_lag(tail: &[u8], head: &[u8], expected: usize, reach: usize, frame_bytes: usize) -> Option<i64> {
    let at = |lag: i64| -> Option<&[u8]> {
        let start = usize::try_from(expected as i64 + lag).ok()? * frame_bytes;
        head.get(start..start + tail.len())
    };
    (0..=reach as i64).flat_map(|d| if d == 0 { vec![0] } else { vec![d, -d] }).find(|lag| at(*lag) == Some(tail))
}

/// A decoder that goes on where a store ends, and the PCM already read from it past that point.
type Resumed = (Box<dyn PcmDecode>, Vec<u8>);

/// One track served as a WAV: its store, its runs and its fill.
pub struct Session {
    /// The cache key of the track as its file was when the session opened.
    key: String,
    plan: SoundPlan,
    pcm: PcmPlan,
    format: Format,
    header: Vec<u8>,
    /// Bytes of PCM in the WAV.
    data_len: u64,
    store: Option<Arc<Store>>,
    source: Arc<dyn PcmSource>,
    /// Most recently used last.
    runs: Mutex<Vec<Arc<Run>>>,
    fill: Mutex<Option<FillJob>>,
    filling: AtomicBool,
    fill_stop: Mutex<Option<Stopper>>,
    /// The player asked for this track and has not let go of it.
    prepared: AtomicBool,
    used: Mutex<Instant>,
}

impl Session {
    /// A session for `plan` (which must have a PCM plan), with its store when there is one.
    pub fn open(key: String, plan: SoundPlan, store: Option<Arc<Store>>, source: Arc<dyn PcmSource>) -> Result<Arc<Session>, MediaError> {
        let pcm = plan.pcm.clone().ok_or_else(|| MediaError::Unsupported("this sound is not played as PCM".into()))?;
        let format = Format::of(&pcm);
        Ok(Arc::new(Session {
            key,
            header: wav_header(&format, pcm.frames),
            data_len: pcm.frames * format.frame_bytes() as u64,
            plan,
            pcm,
            format,
            store,
            source,
            runs: Mutex::new(Vec::new()),
            fill: Mutex::new(None),
            filling: AtomicBool::new(false),
            fill_stop: Mutex::new(None),
            prepared: AtomicBool::new(false),
            used: Mutex::new(Instant::now()),
        }))
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn store(&self) -> Option<&Arc<Store>> {
        self.store.as_ref()
    }

    /// The WAV's length in bytes.
    pub fn len(&self) -> u64 {
        self.header.len() as u64 + self.data_len
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn is_prepared(&self) -> bool {
        self.prepared.load(Ordering::Relaxed)
    }

    /// Whether nothing has used the session for `limit` (and the player does not hold it).
    pub fn is_stale(&self, limit: Duration) -> bool {
        !self.is_prepared() && lock(&self.used).elapsed() > limit && lock(&self.runs).iter().all(|r| r.is_over())
    }

    /// The player asked for the track: the store is filled to the track's end in the background
    /// (unless it already is). `done` runs once it is complete.
    pub fn prepare(self: &Arc<Self>, done: Box<dyn FnOnce() + Send>) {
        self.prepared.store(true, Ordering::Relaxed);
        let Some(store) = self.store.clone() else { return };
        let mut fill = lock(&self.fill);
        if store.is_complete() || store.is_broken() || fill.as_ref().is_some_and(|f| !f.thread.is_finished()) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.filling.store(true, Ordering::Relaxed);
        let (session, flag) = (self.clone(), cancel.clone());
        let spawned = std::thread::Builder::new().name("sound-fill".into()).spawn(move || {
            match session.fill(&store, &flag) {
                Ok(true) => done(),
                Ok(false) => {}
                Err(e) => eprintln!("lumen: storing the sound of {} stopped: {e}", session.plan.source.display()),
            }
            session.filling.store(false, Ordering::Relaxed);
            store.grown.notify_all();
        });
        match spawned {
            Ok(thread) => *fill = Some(FillJob { cancel, thread }),
            Err(e) => {
                self.filling.store(false, Ordering::Relaxed);
                eprintln!("lumen: could not start storing the sound: {e}");
            }
        }
    }

    /// The player let go of the track: the fill and every run stop. What is stored stays for next
    /// time, unless it turned out unusable.
    pub fn close(&self) {
        self.prepared.store(false, Ordering::Relaxed);
        if let Some(job) = lock(&self.fill).take() {
            job.cancel.store(true, Ordering::Relaxed);
            if let Some(stop) = lock(&self.fill_stop).clone() {
                stop();
            }
            if job.thread.join().is_err() {
                eprintln!("lumen: the sound fill panicked");
            }
        }
        for run in lock(&self.runs).drain(..) {
            run.stop();
        }
        if let Some(store) = self.store.as_ref().filter(|s| s.is_broken()) {
            if let Err(e) = fs::remove_file(store.path()) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("lumen: could not remove {}: {e}", store.path().display());
                }
            }
        }
    }

    /// A decoder whose output holds frame `frame`, the bytes to skip before it, and whether its
    /// samples sit exactly where a whole decode puts them. Near the start it decodes from 0 (the
    /// start delay is silence ffmpeg writes only then).
    fn decoder_at(&self, frame: u64, background: bool) -> Result<(Box<dyn PcmDecode>, u64, bool), MediaError> {
        if frame < self.pcm.lead_frames() + self.pcm.rate as u64 {
            Ok((self.source.decode(&self.plan, 0, background)?, frame * self.format.frame_bytes() as u64, true))
        } else {
            Ok((self.source.decode(&self.plan, frame, background)?, 0, false))
        }
    }

    /// Bytes `start..=end` of the WAV, at most one chunk and at least one byte.
    pub fn read(&self, start: u64, end: u64) -> Result<Vec<u8>, ReadError> {
        let total = self.len();
        if start >= total {
            return Err(ReadError::OutOfRange(total));
        }
        *lock(&self.used) = Instant::now();
        let end = end.min(total - 1).min(start + MAX_CHUNK - 1);
        let head = self.header.len() as u64;
        let mut out = Vec::with_capacity((end - start + 1) as usize);
        if start < head {
            out.extend_from_slice(&self.header[start as usize..head.min(end + 1) as usize]);
        }
        if end >= head {
            let at = start.max(head) - head;
            self.data(at, (end - head + 1 - at) as usize, &mut out).map_err(ReadError::Failed)?;
        }
        Ok(out)
    }

    /// Appends at least one and at most `want` bytes of PCM from byte `at`.
    fn data(&self, at: u64, want: usize, out: &mut Vec<u8>) -> Result<(), MediaError> {
        let silence = |out: &mut Vec<u8>| -> Result<(), MediaError> {
            out.resize(out.len() + want, 0);
            Ok(())
        };
        let give = |out: &mut Vec<u8>, bytes: &[u8]| -> Result<(), MediaError> {
            out.extend_from_slice(bytes);
            Ok(())
        };
        // The player reads on from a run that started at a seek: it stays with that run, whose
        // samples may sit a millisecond from the stored ones (changing over would be heard).
        let reading_on = lock(&self.runs).iter().find(|r| !r.exact && r.continues_at(at)).cloned();
        if let Some(run) = reading_on {
            match run.read(at, want) {
                RunRead::Data(bytes) => return give(out, &bytes),
                RunRead::Ended => return silence(out),
                RunRead::NotHere => {}
                RunRead::Failed(e) => {
                    eprintln!("lumen: a sound decoder of {} stopped: {e}", self.plan.source.display());
                    self.forget(&run);
                }
            }
        }
        if let Some(store) = self.store.as_ref().filter(|s| !s.is_broken()) {
            let frame = self.format.frame_bytes() as u64;
            let mut stored = store.frames() * frame;
            // Just past the store's end while it grows: the fill is there sooner than a new decoder.
            if at >= stored && !store.is_complete() && self.filling.load(Ordering::Relaxed) && at < stored + AHEAD {
                let need = (at + want.min(READY) as u64).div_ceil(frame);
                store.wait_for(need, FILL_WAIT, &|| !self.filling.load(Ordering::Relaxed));
                stored = store.frames() * frame;
            }
            if at < stored {
                let n = want.min((stored - at) as usize);
                match store.read(at, n, out) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        eprintln!("lumen: the stored sound {} can't be used: {e}", store.path().display());
                        store.mark_broken();
                    }
                }
            } else if store.is_complete() {
                // Past the track's end (it is shorter than the film): silence.
                return silence(out);
            }
        }
        let runs: Vec<Arc<Run>> = lock(&self.runs).iter().rev().cloned().collect();
        for run in runs {
            match run.read(at, want) {
                RunRead::Data(bytes) => {
                    self.touch(&run);
                    return give(out, &bytes);
                }
                RunRead::Ended => return silence(out),
                RunRead::NotHere => {}
                RunRead::Failed(_) => self.forget(&run),
            }
        }
        let run = self.start_run(at)?;
        match run.read(at, want) {
            RunRead::Data(bytes) => give(out, &bytes),
            RunRead::Ended => silence(out),
            RunRead::NotHere => Err(cancelled()),
            RunRead::Failed(e) => {
                self.forget(&run);
                Err(e)
            }
        }
    }

    fn start_run(&self, at: u64) -> Result<Arc<Run>, MediaError> {
        let frame_bytes = self.format.frame_bytes() as u64;
        let frame = at / frame_bytes;
        let (decoder, skip, exact) = self.decoder_at(frame, false)?;
        let idle = (!self.is_prepared()).then_some(IDLE);
        let run = Run::start(decoder, frame * frame_bytes, skip, exact, idle)?;
        let mut runs = lock(&self.runs);
        runs.retain(|r| !r.is_over());
        while runs.len() >= RUNS {
            runs.remove(0).stop();
        }
        runs.push(run.clone());
        Ok(run)
    }

    fn touch(&self, run: &Arc<Run>) {
        let mut runs = lock(&self.runs);
        if let Some(i) = runs.iter().position(|r| Arc::ptr_eq(r, run)) {
            let r = runs.remove(i);
            runs.push(r);
        }
    }

    fn forget(&self, run: &Arc<Run>) {
        run.stop();
        lock(&self.runs).retain(|r| !Arc::ptr_eq(r, run));
    }

    /// Decodes from the store's end to the track's end into the store. `Ok(true)`: the store is
    /// complete; `Ok(false)`: stopped before that (cancelled, or the store can't be continued).
    fn fill(&self, store: &Store, cancel: &AtomicBool) -> Result<bool, MediaError> {
        let frame_bytes = self.format.frame_bytes();
        let block_bytes = BLOCK * frame_bytes;
        let total = self.pcm.frames;
        let mut at = store.frames();
        let Some((mut decoder, mut pcm)) = self.fill_decoder(store, at)? else { return Ok(false) };
        *lock(&self.fill_stop) = Some(decoder.stopper());
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
        let mut encoders = (0..workers).map(|_| BlockEncoder::new(&self.format)).collect::<Result<Vec<_>, _>>()?;
        let batch = workers * 8 * block_bytes;
        let mut chunk = vec![0u8; 256 * 1024];
        let mut saved = Instant::now();
        let mut ended = false;
        let mut last = Vec::new();
        while at < total {
            if cancel.load(Ordering::Relaxed) || store.is_broken() {
                store.checkpoint()?;
                return Ok(false);
            }
            // A batch of whole blocks; at the track's end, what is left of its last block too.
            let want = batch.min(((total - at) as usize).saturating_mul(frame_bytes));
            while pcm.len() < want && !ended {
                match decoder.read(&mut chunk) {
                    Ok(0) => {
                        ended = true;
                        if let Err(e) = decoder.finish() {
                            store.checkpoint()?;
                            return if cancel.load(Ordering::Relaxed) { Ok(false) } else { Err(e) };
                        }
                    }
                    Ok(n) => pcm.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(MediaError::Io(format!("reading from the decoder: {e}"))),
                }
            }
            let usable = pcm.len().min(want) / frame_bytes * frame_bytes;
            if usable == 0 {
                break;
            }
            let blocks: Vec<&[u8]> = pcm[..usable].chunks(block_bytes).collect();
            let encoded = encode_blocks(&mut encoders, &blocks)?;
            at += (usable / frame_bytes) as u64;
            pcm.drain(..usable);
            // The track's last blocks (the plan's length is reached, or the decoder ended).
            if at >= total || (ended && pcm.len() < frame_bytes) {
                last = encoded;
                break;
            }
            store.append(&encoded)?;
            if saved.elapsed() >= CHECKPOINT {
                store.checkpoint()?;
                saved = Instant::now();
            }
        }
        drop(decoder);
        *lock(&self.fill_stop) = None;
        store.finish(&last, at)?;
        Ok(true)
    }

    /// The decoder that goes on at frame `at` of the store, with the PCM it has read past that
    /// frame. A decode that starts later than 0 is lined up on the stored samples: it starts a
    /// little before `at`, and its samples are matched against the store's last block. `None`:
    /// they could not be matched, so the store can't be continued and is started over next time.
    fn fill_decoder(&self, store: &Store, at: u64) -> Result<Option<Resumed>, MediaError> {
        let frame_bytes = self.format.frame_bytes();
        let reach = (self.pcm.rate as usize * 3).div_ceil(1000);
        let before = BLOCK + reach + self.pcm.rate as usize / 4;
        if at < self.pcm.lead_frames() + self.pcm.rate as u64 + before as u64 {
            let mut decoder = self.source.decode(&self.plan, 0, true)?;
            if read_up_to(decoder.as_mut(), at as usize * frame_bytes)?.len() < at as usize * frame_bytes {
                eprintln!("lumen: the stored sound {} is longer than its track; it is started over next time", store.path().display());
                store.mark_broken();
                return Ok(None);
            }
            return Ok(Some((decoder, Vec::new())));
        }
        let mut decoder = self.source.decode(&self.plan, at - before as u64, true)?;
        let mut head = read_up_to(decoder.as_mut(), (before + reach) * frame_bytes)?;
        let mut tail = Vec::with_capacity(BLOCK * frame_bytes);
        if let Err(e) = store.read((at - BLOCK as u64) * frame_bytes as u64, BLOCK * frame_bytes, &mut tail) {
            eprintln!("lumen: the stored sound {} can't be read ({e}); it is started over next time", store.path().display());
            store.mark_broken();
            return Ok(None);
        }
        match find_lag(&tail, &head, before - BLOCK, reach, frame_bytes) {
            Some(lag) => {
                let start = ((before as i64 + lag) as usize * frame_bytes).min(head.len());
                head.drain(..start);
                Ok(Some((decoder, head)))
            }
            None => {
                eprintln!("lumen: the stored sound {} could not be continued (the decoder's samples do not match it); it is started over next time", store.path().display());
                store.mark_broken();
                Ok(None)
            }
        }
    }
}

/// Reads `len` bytes, or fewer when the decoder ends first.
fn read_up_to(decoder: &mut dyn PcmDecode, len: usize) -> Result<Vec<u8>, MediaError> {
    let mut bytes = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        match decoder.read(&mut bytes[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(MediaError::Io(format!("reading from the decoder: {e}"))),
        }
    }
    bytes.truncate(filled);
    Ok(bytes)
}

// ---------------------------------------------------------------------------------------------
// The route
// ---------------------------------------------------------------------------------------------

/// Answers a request for the WAV of sound track `stream` of `path`: always a part (206) of at
/// most one chunk, as the player's range requests expect. 404 when the track is not one that is
/// played this way.
pub fn respond(req: &http::Request<Vec<u8>>, sounds: &crate::sound_cache::SoundCache, path: &Path, stream: u32) -> http::Response<Vec<u8>> {
    use crate::protocol::{builder, error_response, parse_range, with_cors};
    let session = match sounds.session_for(path, stream) {
        Ok(Some(s)) => s,
        Ok(None) => return error_response(&MediaError::NotFound(String::new())),
        Err(e) => {
            if !matches!(e, MediaError::NotFound(_)) {
                eprintln!("media:// sound {} stream {stream} failed: {e}", path.display());
            }
            return error_response(&e);
        }
    };
    let total = session.len();
    let unsatisfiable = || builder(416).header("Content-Range", format!("bytes */{total}")).body(Vec::new()).expect("static response is valid");
    let (start, end) = match req.headers().get("range").and_then(|v| v.to_str().ok()) {
        Some(range) => match parse_range(range, total) {
            Some(r) => r,
            None => return unsatisfiable(),
        },
        None => (0, total - 1),
    };
    match session.read(start, end) {
        Ok(body) => with_cors(builder(206), req)
            .header("Content-Type", "audio/wav")
            .header("Accept-Ranges", "bytes")
            // The same bytes are a decode of this moment or of the store; nothing is worth keeping.
            .header("Cache-Control", "no-store")
            .header("Content-Range", format!("bytes {start}-{}/{total}", start + body.len() as u64 - 1))
            .body(body)
            .expect("static response is valid"),
        Err(ReadError::OutOfRange(_)) => unsatisfiable(),
        Err(ReadError::Failed(e)) => {
            eprintln!("media:// sound {} stream {stream} at byte {start} failed: {e}", path.display());
            error_response(&e)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    pub(crate) const STEREO: Format = Format { rate: 48_000, channels: 2, bits: 16, mask: 0x3 };
    const SURROUND: Format = Format { rate: 48_000, channels: 6, bits: 24, mask: 0x60F };

    /// Sample `c` of frame `i` of the fake track: noise, so a stretch of it matches only where it
    /// belongs.
    fn sample(i: u64, c: usize, bits: u16) -> i32 {
        let mut x = (i * 8 + c as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 29;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 32;
        // A quarter of full scale.
        (x as i32) >> (34 - bits as u32)
    }

    /// Frames `from..to` of the fake track as PCM.
    pub(crate) fn track(f: &Format, from: u64, to: u64) -> Vec<u8> {
        let bytes = f.sample_bytes();
        let mut out = Vec::with_capacity((to - from) as usize * f.frame_bytes());
        for i in from..to {
            for c in 0..f.channels as usize {
                out.extend_from_slice(&sample(i, c, f.bits).to_le_bytes()[..bytes]);
            }
        }
        out
    }

    /// Decodes the fake track. A decode that starts later than 0 starts `skew(start)` frames late
    /// (ffmpeg's cut at a rounded timestamp).
    pub(crate) struct FakeSource {
        pub format: Format,
        /// The track's real length (the plan may say more).
        pub frames: u64,
        pub skew: fn(u64) -> i64,
        /// Every decode started: (start, background).
        pub opened: Mutex<Vec<(u64, bool)>>,
        pub stopped: Arc<AtomicUsize>,
        /// Sleep per read, to make a decoder slower than its reader.
        pub delay: Duration,
        /// Decodes that start at 0 fail (a broken file).
        pub fail: bool,
    }

    impl FakeSource {
        pub fn new(format: Format, frames: u64) -> FakeSource {
            FakeSource { format, frames, skew: |_| 0, opened: Mutex::new(Vec::new()), stopped: Arc::new(AtomicUsize::new(0)), delay: Duration::ZERO, fail: false }
        }

        pub(crate) fn starts(&self) -> Vec<u64> {
            lock(&self.opened).iter().map(|o| o.0).collect()
        }
    }

    struct FakeDecode {
        format: Format,
        next: u64,
        end: u64,
        rest: Vec<u8>,
        stop: Arc<AtomicBool>,
        stopped: Arc<AtomicUsize>,
        delay: Duration,
        fail: bool,
    }

    impl PcmSource for FakeSource {
        fn decode(&self, _plan: &SoundPlan, start: u64, background: bool) -> Result<Box<dyn PcmDecode>, MediaError> {
            lock(&self.opened).push((start, background));
            let next = if start == 0 { 0 } else { (start as i64 + (self.skew)(start)).max(0) as u64 };
            Ok(Box::new(FakeDecode {
                format: self.format,
                next,
                end: self.frames,
                rest: Vec::new(),
                stop: Arc::new(AtomicBool::new(false)),
                stopped: self.stopped.clone(),
                delay: self.delay,
                fail: self.fail,
            }))
        }
    }

    impl PcmDecode for FakeDecode {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.stop.load(Ordering::Relaxed) || self.fail {
                return Ok(0);
            }
            std::thread::sleep(self.delay);
            if self.rest.is_empty() {
                let frames = (buf.len() / self.format.frame_bytes()).clamp(1, 8192) as u64;
                let to = self.end.min(self.next + frames);
                self.rest = track(&self.format, self.next, to);
                self.next = to;
            }
            let n = buf.len().min(self.rest.len());
            buf[..n].copy_from_slice(&self.rest[..n]);
            self.rest.drain(..n);
            Ok(n)
        }

        fn finish(&mut self) -> Result<(), MediaError> {
            if self.stop.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            if self.fail {
                return Err(MediaError::Decode("ffmpeg: it broke".into()));
            }
            Ok(())
        }

        fn stopper(&self) -> Stopper {
            let (stop, count) = (self.stop.clone(), self.stopped.clone());
            Arc::new(move || {
                if !stop.swap(true, Ordering::Relaxed) {
                    count.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    /// A plan for a track the film's length says is `frames` long.
    pub(crate) fn plan(f: &Format, frames: u64) -> SoundPlan {
        SoundPlan {
            source: PathBuf::from("film.mkv"),
            stream: 1,
            ext: "flac",
            codec_args: Vec::new(),
            duration: Some(frames as f64 / f.rate as f64),
            pcm: Some(PcmPlan { rate: f.rate, channels: f.channels, bits: f.bits, mask: f.mask, lead: 0.0, frames }),
        }
    }

    pub(crate) fn wait_until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(60), "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Reads bytes `from..to` of the session's PCM (not the WAV header) the way the player does:
    /// one request after the other, each from where the last answer ended.
    pub(crate) fn read_pcm(s: &Session, from: u64, to: u64) -> Vec<u8> {
        let head = s.header.len() as u64;
        let mut out = Vec::new();
        while (out.len() as u64) < to - from {
            let at = head + from + out.len() as u64;
            let part = s.read(at, head + to - 1).unwrap();
            assert!(!part.is_empty());
            out.extend(part);
        }
        out
    }

    #[test]
    fn wav_headers_riff_and_rf64() {
        // One hour of 16-bit stereo fits RIFF.
        let frames = 3600 * 48_000u64;
        let h = wav_header(&STEREO, frames);
        assert_eq!(h.len(), 68);
        assert_eq!((&h[..4], &h[8..16]), (&b"RIFF"[..], &b"WAVEfmt "[..]));
        let u32_at = |h: &[u8], i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let u16_at = |h: &[u8], i: usize| u16::from_le_bytes(h[i..i + 2].try_into().unwrap());
        assert_eq!(u32_at(&h, 4) as u64, frames * 4 + 60);
        assert_eq!((u32_at(&h, 16), u16_at(&h, 20), u16_at(&h, 22), u32_at(&h, 24)), (40, 0xFFFE, 2, 48_000));
        assert_eq!((u32_at(&h, 28), u16_at(&h, 32), u16_at(&h, 34), u16_at(&h, 36), u16_at(&h, 38), u32_at(&h, 40)), (192_000, 4, 16, 22, 16, 0x3));
        assert_eq!(&h[44..60], &SUBTYPE_PCM);
        assert_eq!((&h[60..64], u32_at(&h, 64) as u64), (&b"data"[..], frames * 4));
        // Two hours of 24-bit 7.1 (8.3 GB) need RF64: the real sizes are in the ds64 chunk.
        let wide = Format { rate: 48_000, channels: 8, bits: 24, mask: 0x63F };
        let frames = 7200 * 48_000u64;
        let h = wav_header(&wide, frames);
        assert_eq!(h.len(), 104);
        assert_eq!((&h[..4], u32_at(&h, 4), &h[8..16], u32_at(&h, 16)), (&b"RF64"[..], u32::MAX, &b"WAVEds64"[..], 28));
        let u64_at = |i: usize| u64::from_le_bytes(h[i..i + 8].try_into().unwrap());
        assert_eq!((u64_at(20), u64_at(28), u64_at(36)), (frames * 24 + 96, frames * 24, frames));
        assert_eq!((&h[48..52], u16_at(&h, 58), u16_at(&h, 68), u16_at(&h, 70), u32_at(&h, 76)), (&b"fmt "[..], 8, 24, 24, 0x63F));
        assert_eq!((&h[96..100], u32_at(&h, 100)), (&b"data"[..], u32::MAX));
    }

    #[test]
    fn blocks_keep_every_sample_and_damage_is_noticed() {
        for f in [STEREO, SURROUND, Format { rate: 96_000, channels: 8, bits: 24, mask: 0x63F }, Format { rate: 44_100, channels: 1, bits: 16, mask: 0x4 }] {
            let mut enc = BlockEncoder::new(&f).unwrap();
            let mut dec = BlockDecoder::new(&f).unwrap();
            // A whole block and the short one a track ends with.
            for frames in [BLOCK as u64, 1000] {
                let pcm = track(&f, 77, 77 + frames);
                let frame = enc.encode(&pcm).unwrap();
                let mut back = Vec::new();
                assert_eq!(dec.decode(&frame, &mut back).unwrap(), frames as usize);
                assert!(back == pcm, "{f:?} {frames}");
                let mut damaged = frame.clone();
                damaged[frame.len() / 2] ^= 0x10;
                assert!(matches!(dec.decode(&damaged, &mut Vec::new()), Err(MediaError::Decode(_))));
            }
            // Digital silence and full scale.
            for value in [0i32, i32::MAX >> (32 - f.bits), i32::MIN >> (32 - f.bits)] {
                let pcm: Vec<u8> = (0..BLOCK * f.channels as usize).flat_map(|_| value.to_le_bytes()[..f.sample_bytes()].to_vec()).collect();
                let mut back = Vec::new();
                dec.decode(&enc.encode(&pcm).unwrap(), &mut back).unwrap();
                assert!(back == pcm, "{f:?} {value}");
            }
        }
        // Several encoders give the blocks back in order.
        let pcm = track(&SURROUND, 0, 5 * BLOCK as u64 + 10);
        let blocks: Vec<&[u8]> = pcm.chunks(BLOCK * SURROUND.frame_bytes()).collect();
        let mut encoders: Vec<BlockEncoder> = (0..4).map(|_| BlockEncoder::new(&SURROUND).unwrap()).collect();
        let frames = encode_blocks(&mut encoders, &blocks).unwrap();
        assert_eq!(frames.len(), 6);
        let mut dec = BlockDecoder::new(&SURROUND).unwrap();
        let mut back = Vec::new();
        for frame in &frames {
            dec.decode(frame, &mut back).unwrap();
        }
        assert!(back == pcm);
        assert_eq!(crc16(b"123456789"), 0xFEE8);
    }

    #[test]
    fn every_kind_of_sound_is_kept_and_none_takes_more_room_than_its_pcm() {
        let f = Format { rate: 48_000, channels: 3, bits: 24, mask: 0x7 };
        let pcm_of = |frames: usize, value: &dyn Fn(usize, usize) -> i32| -> Vec<u8> {
            (0..frames).flat_map(|i| (0..3).flat_map(move |c| value(i, c).to_le_bytes()[..3].to_vec()).collect::<Vec<u8>>()).collect()
        };
        let tone = |i: usize, c: usize| ((i as f64 * (0.01 + c as f64 * 0.013)).sin() * 3_000_000.0) as i32 + sample(i as u64, c, 12);
        let (top, bottom) = (i32::MAX >> 8, i32::MIN >> 8);
        let cases: [(&str, Vec<u8>, f64); 8] = [
            // Music-like sound: a tone with a little noise on it, predicted well.
            ("tone", pcm_of(BLOCK, &tone), 0.6),
            // 16-bit sound in a 24-bit track (a DTS-HD MA core): the empty low byte is left out.
            ("16 in 24", pcm_of(BLOCK, &|i, c| (tone(i, c) >> 8) << 8), 0.45),
            // A click in silence (a bit per sample of its channel, the silent ones a few bytes),
            // and one channel silent while the others play.
            ("click", pcm_of(BLOCK, &|i, c| if i == 1234 && c == 1 { bottom } else { 0 }), 0.015),
            // A square wave between the extremes: the predictors' errors leave the sample range.
            ("square", pcm_of(BLOCK, &|i, _| if (i / 3) % 2 == 0 { top } else { bottom }), 1.001),
            ("one silent", pcm_of(BLOCK, &|i, c| if c == 2 { 0 } else { tone(i, c) }), 0.4),
            // The loudest noise there is: stored as it is, a few bytes of headers on top.
            ("full noise", pcm_of(BLOCK, &|i, c| if sample(i as u64, c, 24) & 1 == 0 { top } else { bottom }), 1.001),
            ("noise", pcm_of(BLOCK, &|i, c| sample(i as u64, c, 24) << 2), 1.001),
            // A last block of an odd length (no partitions), and one shorter than any predictor.
            ("odd", pcm_of(4095, &tone), 0.6),
        ];
        let mut enc = BlockEncoder::new(&f).unwrap();
        let mut dec = BlockDecoder::new(&f).unwrap();
        for (name, pcm, most) in &cases {
            let frame = enc.encode(pcm).unwrap();
            let mut back = Vec::new();
            dec.decode(&frame, &mut back).unwrap();
            assert!(back == *pcm, "{name}");
            assert!(frame.len() as f64 <= pcm.len() as f64 * most + 32.0, "{name}: {} of {}", frame.len(), pcm.len());
        }
        for frames in [1, 2, 5, 33, 40, 100] {
            let pcm = pcm_of(frames, &tone);
            let mut back = Vec::new();
            assert_eq!(dec.decode(&enc.encode(&pcm).unwrap(), &mut back).unwrap(), frames);
            assert!(back == pcm, "{frames}");
        }
        // Nothing, more than a block, or half a frame can't be a block.
        assert!(enc.encode(&[]).is_err() && enc.encode(&[0; 10]).is_err() && enc.encode(&vec![0; (BLOCK + 1) * 9]).is_err());
        assert!(BlockEncoder::new(&Format { rate: 48_000, channels: 9, bits: 24, mask: 0 }).is_err());
        assert_eq!(crc8(b"123456789"), 0xF4);
    }

    /// A store at `path` that holds the whole blocks of `pcm` (the start of a track of `total`
    /// frames), as a fill that was stopped there leaves it. Returns the frames stored.
    pub(crate) fn store_prefix(path: &Path, f: &Format, total: u64, pcm: &[u8]) -> u64 {
        let store = Store::open(path, *f, total, true).unwrap().unwrap();
        let blocks: Vec<&[u8]> = pcm.chunks_exact(BLOCK * f.frame_bytes()).collect();
        store.append(&encode_blocks(&mut [BlockEncoder::new(f).unwrap()], &blocks).unwrap()).unwrap();
        store.checkpoint().unwrap();
        store.frames()
    }

    fn encode(f: &Format, from: u64, to: u64) -> Vec<Vec<u8>> {
        let pcm = track(f, from, to);
        let blocks: Vec<&[u8]> = pcm.chunks(BLOCK * f.frame_bytes()).collect();
        encode_blocks(&mut [BlockEncoder::new(f).unwrap()], &blocks).unwrap()
    }

    #[test]
    fn the_store_keeps_what_was_checkpointed_and_goes_on_from_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.lsnd");
        let b = BLOCK as u64;
        let total = 10 * b + 100;
        assert!(Store::open(&path, STEREO, total, false).unwrap().is_none());
        assert!(!path.exists());
        let store = Store::open(&path, STEREO, total, true).unwrap().unwrap();
        assert_eq!((store.frames(), store.is_complete()), (0, false));
        assert!(matches!(store.read(0, 4, &mut Vec::new()), Err(MediaError::NotFound(_))));
        store.append(&encode(&STEREO, 0, 3 * b)).unwrap();
        store.checkpoint().unwrap();
        store.append(&encode(&STEREO, 3 * b, 5 * b)).unwrap();
        assert_eq!(store.frames(), 5 * b);
        // Any byte range of what is stored, across blocks and not on frame boundaries.
        let mut got = Vec::new();
        let len = 4 * (2 * BLOCK + 5);
        store.read(4 * (b - 3) + 1, len, &mut got).unwrap();
        assert!(got == track(&STEREO, b - 3, 3 * b + 3)[1..len + 1]);
        assert!(matches!(store.read(4 * 5 * b - 4, 8, &mut Vec::new()), Err(MediaError::NotFound(_))));
        drop(store);
        // Opened again (the app was closed, or crashed): the two blocks after the checkpoint are gone.
        let store = Store::open(&path, STEREO, total, true).unwrap().unwrap();
        assert_eq!(store.frames(), 3 * b);
        let len = fs::metadata(&path).unwrap().len();
        store.append(&encode(&STEREO, 3 * b, 9 * b)).unwrap();
        assert!(!store.wait_for(9 * b + 1, Duration::from_millis(20), &|| false));
        // The last blocks and the track's real length come together.
        store.finish(&encode(&STEREO, 9 * b, 10 * b + 100), 10 * b + 100).unwrap();
        assert_eq!((store.frames(), store.is_complete()), (total, true));
        assert!(store.wait_for(total, Duration::ZERO, &|| false) && !store.wait_for(total + 1, Duration::ZERO, &|| false));
        assert!(matches!(store.append(&encode(&STEREO, 0, b)), Err(e) if e.kind() == std::io::ErrorKind::Other));
        drop(store);
        // A finished store is found finished, also by an opening that may not write.
        let store = Store::open(&path, STEREO, total, false).unwrap().unwrap();
        assert_eq!((store.frames(), store.is_complete()), (total, true));
        let mut got = Vec::new();
        store.read(0, total as usize * 4, &mut got).unwrap();
        assert!(got == track(&STEREO, 0, total));
        drop(store);
        // Its last block cut off (a file damaged on disk): the blocks before it are still good.
        let whole = fs::metadata(&path).unwrap().len();
        File::options().write(true).open(&path).unwrap().set_len(whole - 10).unwrap();
        let store = Store::open(&path, STEREO, total, true).unwrap().unwrap();
        assert_eq!((store.frames(), store.is_complete()), (10 * b, false));
        assert!(fs::metadata(&path).unwrap().len() > len);
        drop(store);
        // A byte flipped inside a block: reading it fails instead of playing noise.
        let mut bytes = fs::read(&path).unwrap();
        let n = bytes.len();
        bytes[n - 50] ^= 0xFF;
        fs::write(&path, &bytes).unwrap();
        let store = Store::open(&path, STEREO, total, true).unwrap().unwrap();
        assert!(matches!(store.read(4 * 9 * b, 16, &mut Vec::new()), Err(MediaError::Decode(_))));
        assert!(store.read(0, 16, &mut Vec::new()).is_ok());
        drop(store);
        // Another track length or format (a new plan): the file is started over, or not used.
        assert!(Store::open(&path, STEREO, total + b, false).unwrap().is_none());
        assert!(Store::open(&path, SURROUND, total, false).unwrap().is_none());
        let store = Store::open(&path, STEREO, total + b, true).unwrap().unwrap();
        assert_eq!(store.frames(), 0);
        assert_eq!(fs::metadata(&path).unwrap().len(), HEADER_BYTES + 12 * 8);
    }

    #[test]
    fn lag_of_a_late_or_early_decode() {
        let f = STEREO;
        let tail = track(&f, 1000, 1100);
        for late in [0i64, 1, -1, 37, -48, 144, -144] {
            // `head` should start at frame 700 and starts `late` frames after it.
            let head = track(&f, (700 + late) as u64, 1400);
            assert_eq!(find_lag(&tail, &head, 300, 144, 4), Some(-late), "{late}");
        }
        // Further off than a timestamp's rounding, or another part of the track altogether.
        assert_eq!(find_lag(&tail, &track(&f, 845, 1400), 300, 144, 4), None);
        assert_eq!(find_lag(&tail, &track(&f, 5000, 5800), 300, 144, 4), None);
        // Silence matches everywhere: the lag nearest to none is taken.
        assert_eq!(find_lag(&[0; 400], &[0; 4000], 300, 144, 4), Some(0));
        // Too little decoded to hold the tail at all.
        assert_eq!(find_lag(&tail, &tail[..100], 300, 144, 4), None);
    }

    fn open(f: &Format, planned: u64, source: &Arc<FakeSource>, store: Option<&Path>) -> Arc<Session> {
        let store = store.map(|p| Arc::new(Store::open(p, *f, planned, true).unwrap().unwrap()));
        Session::open("key".into(), plan(f, planned), store, source.clone()).unwrap()
    }

    #[test]
    fn plays_from_the_start_and_from_any_moment_without_a_store() {
        let f = STEREO;
        let frames = 400 * 48_000u64;
        let source = Arc::new(FakeSource::new(f, frames));
        let s = open(&f, frames, &source, None);
        assert_eq!(s.len(), 68 + frames * 4);
        // The first request gets the header and the first sound in one answer of at most a chunk.
        let first = s.read(0, u64::MAX).unwrap();
        assert!(first.len() >= 68 + READY && first.len() as u64 <= MAX_CHUNK);
        assert!(first[..68] == wav_header(&f, frames)[..]);
        assert!(first[68..] == track(&f, 0, (first.len() as u64 - 68) / 4));
        // Reading on, and a part of the header alone.
        assert!(read_pcm(&s, first.len() as u64 - 68, 4 * 48_000 * 4) == track(&f, (first.len() as u64 - 68) / 4, 4 * 48_000));
        assert_eq!(s.read(4, 11).unwrap(), wav_header(&f, frames)[4..12]);
        assert_eq!(source.starts(), [0]);
        // A seek to the middle is a new decode from there, at a byte that is not a frame's first.
        let at = 200 * 48_000 * 4 + 2;
        assert!(read_pcm(&s, at, at + 1_000_000) == track(&f, 200 * 48_000, 200 * 48_000 + 250_001)[2..1_000_002]);
        assert_eq!(source.starts(), [0, 200 * 48_000]);
        // Near the end, up to the WAV's last byte; past it there is nothing.
        let tail = read_pcm(&s, (frames - 1000) * 4, frames * 4);
        assert!(tail == track(&f, frames - 1000, frames));
        assert_eq!(s.read(s.len(), u64::MAX), Err(ReadError::OutOfRange(s.len())));
        assert_eq!(source.starts().len(), 3);
        // Going back to the start: its decoder is still there, waiting where the player left it.
        assert!(read_pcm(&s, 4 * 48_000 * 4, 5 * 48_000 * 4) == track(&f, 4 * 48_000, 5 * 48_000));
        assert_eq!(source.starts().len(), 3);
        // A step ahead that the start's decoder reaches soon is waited for, not decoded anew.
        assert!(read_pcm(&s, 30 * 48_000 * 4, 30 * 48_000 * 4 + 400) == track(&f, 30 * 48_000, 30 * 48_000 + 100));
        assert_eq!(source.starts().len(), 3);
        // A fourth position: the decoder used longest ago (the middle one) is stopped.
        read_pcm(&s, 300 * 48_000 * 4, 300 * 48_000 * 4 + 100);
        assert_eq!((source.starts().len(), source.stopped.load(Ordering::Relaxed)), (4, 1));
        s.close();
        wait_until("every decoder stopped", || source.stopped.load(Ordering::Relaxed) == 4);
    }

    #[test]
    fn a_decoder_waits_for_the_player_and_a_track_shorter_than_the_film_ends_in_silence() {
        let f = STEREO;
        // The film is 70 s; the track ends after 60 s.
        let (planned, real) = (70 * 48_000u64, 60 * 48_000u64);
        let source = Arc::new(FakeSource::new(f, real));
        let s = open(&f, planned, &source, None);
        s.read(0, 99).unwrap();
        let run = lock(&s.runs)[0].clone();
        wait_until("the decoder is ahead", || lock(&run.state).buf.len() as u64 >= AHEAD);
        std::thread::sleep(Duration::from_millis(50));
        // It stays at most AHEAD (and one read) past the player, and drops what lies far behind.
        assert!((lock(&run.state).buf.len() as u64) < AHEAD + 300_000);
        read_pcm(&s, 32, 6_000_000);
        wait_until("it moved on", || lock(&run.state).base > 0);
        assert!(lock(&run.state).base <= 6_000_000 - BACK);
        // The end of the track, then silence up to the film's end.
        let end = read_pcm(&s, (real - 10) * 4, planned * 4);
        assert!(end[..40] == track(&f, real - 10, real));
        assert!(end[40..].iter().all(|b| *b == 0));
        // A seek past the track's end is silence too.
        assert!(read_pcm(&s, (real + 48_000) * 4, (real + 48_001) * 4) == [0; 4]);
        s.close();
    }

    #[test]
    fn a_failing_decoder_is_an_error_not_silence() {
        let f = STEREO;
        let mut source = FakeSource::new(f, 48_000);
        source.fail = true;
        let source = Arc::new(source);
        let dir = tempfile::tempdir().unwrap();
        let s = open(&f, 48_000, &source, Some(&dir.path().join("a.lsnd")));
        assert_eq!(s.read(0, 9).unwrap().len(), 10);
        assert_eq!(s.read(68, 999), Err(ReadError::Failed(MediaError::Decode("ffmpeg: it broke".into()))));
        // The fill fails the same way: nothing is stored, and the store is not called complete.
        s.prepare(Box::new(|| panic!("not complete")));
        wait_until("the fill gave up", || !s.filling.load(Ordering::Relaxed));
        let store = s.store().unwrap();
        assert_eq!((store.frames(), store.is_complete(), store.is_broken()), (0, false, false));
        s.close();
    }

    #[test]
    fn the_fill_stores_the_whole_track_and_the_store_then_serves_it() {
        let f = SURROUND;
        // 9.5 blocks of sound in a film a little longer.
        let (planned, real) = (10 * BLOCK as u64 + 50, 9 * BLOCK as u64 + 2000);
        let source = Arc::new(FakeSource::new(f, real));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.lsnd");
        let done = Arc::new(AtomicUsize::new(0));
        let s = open(&f, planned, &source, Some(&path));
        let counted = done.clone();
        s.prepare(Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        wait_until("the store is complete", || done.load(Ordering::SeqCst) == 1);
        let store = s.store().unwrap();
        assert_eq!((store.frames(), store.is_complete()), (real, true));
        assert_eq!(*lock(&source.opened), [(0, true)]);
        // Everything now comes from the store: no decoder is started for any position.
        let all = read_pcm(&s, 0, planned * 18);
        assert!(all[..real as usize * 18] == track(&f, 0, real));
        assert!(all[real as usize * 18..].iter().all(|b| *b == 0));
        assert!(read_pcm(&s, 5 * BLOCK as u64 * 18 + 7, 6 * BLOCK as u64 * 18) == track(&f, 5 * BLOCK as u64, 6 * BLOCK as u64)[7..]);
        assert_eq!(source.starts(), [0]);
        s.close();
        // Next time the film is opened nothing is decoded at all.
        let again = open(&f, planned, &source, Some(&path));
        again.prepare(Box::new(|| panic!("already complete")));
        assert!(read_pcm(&again, 0, 100 * 18) == track(&f, 0, 100));
        assert_eq!(source.starts(), [0]);
        again.close();
    }

    #[test]
    fn a_fill_that_was_stopped_goes_on_next_time_lined_up_on_the_stored_samples() {
        let f = STEREO;
        let frames = 30 * 48_000u64;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.lsnd");
        // A decode that starts later than 0 is up to 40 frames early or late, as ffmpeg's is.
        let mut source = FakeSource::new(f, frames);
        source.skew = |start| (start % 81) as i64 - 40;
        source.delay = Duration::from_millis(1);
        let source = Arc::new(source);
        let s = open(&f, frames, &source, Some(&path));
        s.prepare(Box::new(|| panic!("stopped before the end")));
        wait_until("some of it is stored", || s.store().unwrap().frames() > 6 * 48_000);
        // The viewer leaves: the fill stops and what it stored stays.
        s.close();
        assert_eq!(source.stopped.load(Ordering::Relaxed), 1);
        let kept = Store::open(&path, f, frames, false).unwrap().unwrap().frames();
        assert!(kept > 5 * 48_000 && kept < frames && kept.is_multiple_of(BLOCK as u64), "{kept}");
        // Back again: the fill starts a little before the store's end, not at 0.
        let done = Arc::new(AtomicUsize::new(0));
        let again = open(&f, frames, &source, Some(&path));
        let counted = done.clone();
        again.prepare(Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        wait_until("the store is complete", || done.load(Ordering::SeqCst) == 1);
        let opened = lock(&source.opened).clone();
        assert_eq!(opened.len(), 2);
        assert!(opened[1].1 && opened[1].0 < kept && opened[1].0 > kept - 48_000, "{opened:?}");
        assert_ne!((source.skew)(opened[1].0), 0);
        // Every sample is where a decode in one go puts it.
        let mut all = Vec::new();
        again.store().unwrap().read(0, frames as usize * 4, &mut all).unwrap();
        assert!(all == track(&f, 0, frames));
        again.close();
    }

    #[test]
    fn a_store_that_cannot_be_continued_is_started_over_next_time() {
        let f = STEREO;
        let frames = 20 * 48_000u64;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.lsnd");
        // Five seconds are stored.
        let store = Store::open(&path, f, frames, true).unwrap().unwrap();
        let kept = 5 * 48_000 / BLOCK as u64 * BLOCK as u64;
        store.append(&encode(&f, 0, kept)).unwrap();
        store.checkpoint().unwrap();
        drop(store);
        // The decoder is half a second off: far more than a timestamp's rounding.
        let mut source = FakeSource::new(f, frames);
        source.skew = |_| 24_000;
        let source = Arc::new(source);
        let s = open(&f, frames, &source, Some(&path));
        s.prepare(Box::new(|| panic!("can't be complete")));
        wait_until("the fill gave up", || !s.filling.load(Ordering::Relaxed));
        let store = s.store().unwrap();
        assert!(store.is_broken() && store.frames() == kept);
        // The track still plays (from a decoder, the store is not trusted any more).
        assert!(read_pcm(&s, 0, 400) == track(&f, 0, 100));
        s.close();
        assert!(!path.exists());
    }

    #[test]
    fn a_seek_plays_from_a_decoder_until_the_store_has_that_part() {
        let f = STEREO;
        let frames = 60 * 48_000u64;
        let dir = tempfile::tempdir().unwrap();
        let mut source = FakeSource::new(f, frames);
        // Decodes that start at a seek are 20 frames late.
        source.skew = |_| 20;
        source.delay = Duration::from_micros(300);
        let source = Arc::new(source);
        let s = open(&f, frames, &source, Some(&dir.path().join("a.lsnd")));
        let done = Arc::new(AtomicUsize::new(0));
        let counted = done.clone();
        s.prepare(Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        // A seek to 50 s while the fill has only begun: sound comes from a decoder started there.
        let at = 50 * 48_000u64;
        let before = Instant::now();
        let first = read_pcm(&s, at * 4, at * 4 + 400_000);
        assert!(s.store().unwrap().frames() < at, "the fill was not meant to be there yet");
        assert!(before.elapsed() < Duration::from_secs(5));
        assert!(first == track(&f, at + 20, at + 100_020));
        assert!(lock(&source.opened).contains(&(at, false)));
        wait_until("the store is complete", || done.load(Ordering::SeqCst) == 1);
        // The player reads on from that decoder: the same 20 frames late, not a jump back to exact.
        let next = read_pcm(&s, at * 4 + 400_000, at * 4 + 800_000);
        assert!(next == track(&f, at + 100_020, at + 200_020));
        // A new seek, even to the same place, is answered from the store, exactly.
        let opened = lock(&source.opened).len();
        assert!(read_pcm(&s, at * 4, at * 4 + 400_000) == track(&f, at, at + 100_000));
        assert!(read_pcm(&s, 7 * 48_000 * 4, 7 * 48_000 * 4 + 4000) == track(&f, 7 * 48_000, 7 * 48_000 + 1000));
        assert_eq!(lock(&source.opened).len(), opened);
        s.close();
    }

    #[test]
    fn reading_at_the_stores_end_waits_for_the_fill_instead_of_starting_a_decoder() {
        let f = STEREO;
        let frames = 20 * 48_000u64;
        let dir = tempfile::tempdir().unwrap();
        let mut source = FakeSource::new(f, frames);
        source.delay = Duration::from_millis(2);
        let source = Arc::new(source);
        let s = open(&f, frames, &source, Some(&dir.path().join("a.lsnd")));
        s.prepare(Box::new(|| {}));
        // From the start, as fast as answers come: always at the store's end or inside it.
        assert!(read_pcm(&s, 0, 3 * 48_000 * 4) == track(&f, 0, 3 * 48_000));
        assert_eq!(*lock(&source.opened), [(0, true)]);
        assert!(lock(&s.runs).is_empty());
        s.close();
    }

    #[test]
    fn a_session_nobody_prepared_only_plays_and_its_decoders_end_by_themselves() {
        let f = STEREO;
        let frames = 60 * 48_000u64;
        let source = Arc::new(FakeSource::new(f, frames));
        let s = open(&f, frames, &source, None);
        assert!(!s.is_prepared() && !s.is_stale(Duration::from_secs(60)));
        // Started with a short limit instead of the real one.
        let (decoder, skip, exact) = s.decoder_at(0, false).unwrap();
        let run = Run::start(decoder, 0, skip, exact, Some(Duration::from_millis(50))).unwrap();
        assert!(matches!(run.read(0, 100), RunRead::Data(d) if d == track(&f, 0, 25)));
        wait_until("the unused decoder ended", || lock(&run.state).stopped);
        assert!(matches!(run.read(100, 100), RunRead::NotHere));
        assert!(run.is_over());
        // A run started through the session of a track nobody holds has the limit too.
        s.read(68, 99).unwrap();
        assert!(!s.is_stale(Duration::ZERO));
        lock(&s.runs)[0].stop();
        assert!(s.is_stale(Duration::ZERO) && !s.is_stale(Duration::from_secs(60)));
    }

    /// Not a test of behaviour: how fast blocks are encoded and decoded (see the numbers in PRODUCT.md).
    #[test]
    #[ignore]
    fn block_speed() {
        for f in [SURROUND, Format { rate: 48_000, channels: 8, bits: 24, mask: 0x63F }] {
            let seconds = 20u64;
            let pcm = track(&f, 0, seconds * 48_000);
            let blocks: Vec<&[u8]> = pcm.chunks(BLOCK * f.frame_bytes()).collect();
            for workers in [1, 4] {
                let mut encoders: Vec<BlockEncoder> = (0..workers).map(|_| BlockEncoder::new(&f).unwrap()).collect();
                let start = Instant::now();
                let frames = encode_blocks(&mut encoders, &blocks).unwrap();
                let took = start.elapsed().as_secs_f64();
                let size: usize = frames.iter().map(Vec::len).sum();
                eprintln!("{} ch, {workers} encoder(s): {:.0}x real time, {:.0} % of the PCM", f.channels, seconds as f64 / took, size as f64 * 100.0 / pcm.len() as f64);
                if workers == 1 {
                    let mut dec = BlockDecoder::new(&f).unwrap();
                    let mut back = Vec::with_capacity(pcm.len());
                    let start = Instant::now();
                    for frame in &frames {
                        dec.decode(frame, &mut back).unwrap();
                    }
                    eprintln!("{} ch decode: {:.0}x real time", f.channels, seconds as f64 / start.elapsed().as_secs_f64());
                }
            }
        }
    }
}
