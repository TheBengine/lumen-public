//! HDR video frames to SDR, on the pixels: the PQ (HDR10) or HLG signal becomes light again,
//! BT.2020 becomes BT.709 in linear light, highlights above SDR white are rolled off with the
//! BT.2390 curve, and the result is sRGB. For the small pictures Lumen makes of a film (seek-bar
//! previews, timeline strips, frame grabs), which otherwise show the HDR signal as if it were SDR:
//! grey and washed out. No dependency on the rest of Lumen.
//!
//! Levels: SDR white is 203 cd/m2 (BT.2408), the film's peak is taken as 1000 cd/m2 (what nearly
//! all HDR10 is mastered at; brighter pixels clip to white). BT.2390 rather than a filmic curve
//! (Hable): it leaves everything below its knee (88 cd/m2 here, sRGB 176) exactly as graded, so
//! skin and mid-greys match the SDR version of the film, and only the highlights are compressed.
//! The curve works on the largest of R, G and B, so a colour keeps its hue and never clips.

use std::sync::OnceLock;

/// How the signal encodes light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transfer {
    /// SMPTE ST 2084 (HDR10, HDR10+, Dolby Vision's HDR10 layer).
    Pq,
    /// ARIB STD-B67 (HLG).
    Hlg,
}

/// The colour primaries of the signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Primaries {
    Bt2020,
    /// P3 with the D65 white point (SMPTE EG 432-1).
    P3,
    Bt709,
}

/// What an HDR video's pixels mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hdr {
    pub transfer: Transfer,
    pub primaries: Primaries,
}

impl Hdr {
    /// From FFmpeg's names (`color_transfer`, `color_primaries`). `None` for SDR. HDR video that
    /// does not name its primaries is BT.2020.
    pub fn from_names(transfer: Option<&str>, primaries: Option<&str>) -> Option<Hdr> {
        let transfer = match transfer? {
            "smpte2084" => Transfer::Pq,
            "arib-std-b67" => Transfer::Hlg,
            _ => return None,
        };
        let primaries = match primaries {
            Some("bt709") => Primaries::Bt709,
            Some("smpte432") => Primaries::P3,
            _ => Primaries::Bt2020,
        };
        Some(Hdr { transfer, primaries })
    }
}

/// The matrix a video's YCbCr was made from R'G'B' with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum YuvMatrix {
    /// BT.2020 non-constant luminance (what HDR video uses).
    Bt2020,
    Bt709,
    Bt601,
}

impl YuvMatrix {
    /// The weights of red and blue in luma.
    fn weights(self) -> (f32, f32) {
        match self {
            YuvMatrix::Bt2020 => (0.2627, 0.0593),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
            YuvMatrix::Bt601 => (0.299, 0.114),
        }
    }
}

/// SDR white in an HDR picture, cd/m2 (BT.2408).
const SDR_WHITE: f32 = 203.0;
/// The brightest light the curve keeps apart, cd/m2; also the HLG reference display's peak.
const PEAK: f32 = 1000.0;
/// HLG's system gamma on a 1000 cd/m2 display (BT.2100).
const HLG_GAMMA: f32 = 1.2;

/// Light in cd/m2 of a PQ signal value in 0..=1 (SMPTE ST 2084).
fn pq_to_nits(signal: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = 2523.0 / 4096.0 * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = 2413.0 / 4096.0 * 32.0;
    const C3: f32 = 2392.0 / 4096.0 * 32.0;
    let p = signal.clamp(0.0, 1.0).powf(1.0 / M2);
    10000.0 * ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1)
}

/// The PQ signal value of light in cd/m2.
fn nits_to_pq(nits: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = 2523.0 / 4096.0 * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = 2413.0 / 4096.0 * 32.0;
    const C3: f32 = 2392.0 / 4096.0 * 32.0;
    let y = (nits / 10000.0).clamp(0.0, 1.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}

/// Scene light in 0..=1 of an HLG signal value in 0..=1 (BT.2100 inverse OETF).
fn hlg_to_scene(signal: f32) -> f32 {
    const A: f32 = 0.178_832_77;
    const B: f32 = 0.284_668_92;
    const C: f32 = 0.559_910_7;
    let s = signal.clamp(0.0, 1.0);
    if s <= 0.5 {
        s * s / 3.0
    } else {
        (((s - C) / A).exp() + B) / 12.0
    }
}

/// The BT.2390 roll-off (EETF) from a 1000 cd/m2 picture to SDR white: light in cd/m2 to light in
/// cd/m2, at most `SDR_WHITE`. Below the knee nothing changes.
fn roll_off(nits: f32) -> f32 {
    let source_peak = nits_to_pq(PEAK);
    let e1 = (nits_to_pq(nits) / source_peak).min(1.0);
    let max_lum = nits_to_pq(SDR_WHITE) / source_peak;
    let knee = 1.5 * max_lum - 0.5;
    if e1 < knee {
        return nits;
    }
    let t = (e1 - knee) / (1.0 - knee);
    let (t2, t3) = (t * t, t * t * t);
    let e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (-2.0 * t3 + 3.0 * t2) * max_lum;
    pq_to_nits(e2 * source_peak).min(SDR_WHITE)
}

fn srgb_encode(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Entries of the roll-off table; it covers light from black to `PEAK`.
const ROLL_STEPS: usize = 2048;
/// Entries of the sRGB table; it covers 0..=1.
const SRGB_STEPS: usize = 16384;

/// The tables every frame shares, made once.
struct Shared {
    /// For light `i / (ROLL_STEPS - 1) * PEAK / SDR_WHITE` (1.0 is SDR white): what to multiply
    /// the pixel by.
    roll: Vec<f32>,
    /// The sRGB byte of linear `i / (SRGB_STEPS - 1)`.
    srgb: Vec<u8>,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        roll: (0..ROLL_STEPS)
            .map(|i| {
                let nits = i as f32 / (ROLL_STEPS - 1) as f32 * PEAK;
                if nits > 0.0 {
                    roll_off(nits) / nits
                } else {
                    1.0
                }
            })
            .collect(),
        srgb: (0..SRGB_STEPS).map(|i| (srgb_encode(i as f32 / (SRGB_STEPS - 1) as f32) * 255.0).round() as u8).collect(),
    })
}

/// The light of every signal value of a channel with `levels` values. PQ: display light where 1.0
/// is SDR white. HLG: scene light in 0..=1 (the display's light needs the whole pixel).
fn light_table(transfer: Transfer, levels: usize) -> Vec<f32> {
    (0..levels)
        .map(|i| {
            let signal = i as f32 / (levels - 1) as f32;
            match transfer {
                Transfer::Pq => pq_to_nits(signal) / SDR_WHITE,
                Transfer::Hlg => hlg_to_scene(signal),
            }
        })
        .collect()
}

fn light_8(transfer: Transfer) -> &'static [f32] {
    static PQ: OnceLock<Vec<f32>> = OnceLock::new();
    static HLG: OnceLock<Vec<f32>> = OnceLock::new();
    match transfer {
        Transfer::Pq => PQ.get_or_init(|| light_table(transfer, 256)),
        Transfer::Hlg => HLG.get_or_init(|| light_table(transfer, 256)),
    }
}

fn light_16(transfer: Transfer) -> &'static [f32] {
    static PQ: OnceLock<Vec<f32>> = OnceLock::new();
    static HLG: OnceLock<Vec<f32>> = OnceLock::new();
    match transfer {
        Transfer::Pq => PQ.get_or_init(|| light_table(transfer, 65536)),
        Transfer::Hlg => HLG.get_or_init(|| light_table(transfer, 65536)),
    }
}

/// Linear light in the signal's primaries to linear BT.709 (rows).
fn to_bt709(primaries: Primaries) -> [[f32; 3]; 3] {
    match primaries {
        Primaries::Bt2020 => [[1.660_491, -0.587_641, -0.072_85], [-0.124_55, 1.132_9, -0.008_349], [-0.018_151, -0.100_579, 1.118_73]],
        Primaries::P3 => [[1.224_94, -0.224_94, 0.0], [-0.042_057, 1.042_057, 0.0], [-0.019_638, -0.078_636, 1.098_274]],
        Primaries::Bt709 => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    }
}

/// One frame's worth of settings.
struct Mapper {
    hlg: bool,
    matrix: [[f32; 3]; 3],
    shared: &'static Shared,
}

impl Mapper {
    fn new(hdr: Hdr) -> Mapper {
        Mapper { hlg: hdr.transfer == Transfer::Hlg, matrix: to_bt709(hdr.primaries), shared: shared() }
    }

    /// A pixel's light (from the light table of its transfer) to sRGB bytes.
    #[inline]
    fn map(&self, [mut r, mut g, mut b]: [f32; 3]) -> [u8; 3] {
        if self.hlg {
            // Scene light to the light of a 1000 cd/m2 display (the OOTF), 1.0 being SDR white.
            let luma = 0.2627 * r + 0.6780 * g + 0.0593 * b;
            let gain = if luma > 0.0 { luma.powf(HLG_GAMMA - 1.0) * (PEAK / SDR_WHITE) } else { 0.0 };
            r *= gain;
            g *= gain;
            b *= gain;
        }
        let m = &self.matrix;
        // Colours outside BT.709 clip to its edge.
        let mut rgb = [
            (m[0][0] * r + m[0][1] * g + m[0][2] * b).max(0.0),
            (m[1][0] * r + m[1][1] * g + m[1][2] * b).max(0.0),
            (m[2][0] * r + m[2][1] * g + m[2][2] * b).max(0.0),
        ];
        let top = rgb[0].max(rgb[1]).max(rgb[2]);
        let at = top * (SDR_WHITE / PEAK) * (ROLL_STEPS - 1) as f32;
        let scale = if at >= (ROLL_STEPS - 1) as f32 {
            // Brighter than the peak: white, in the pixel's own colour.
            1.0 / top
        } else {
            let i = at as usize;
            let roll = &self.shared.roll;
            roll[i] + (roll[i + 1] - roll[i]) * (at - i as f32)
        };
        for c in &mut rgb {
            *c = (*c * scale).min(1.0);
        }
        let srgb = &self.shared.srgb;
        let byte = |v: f32| srgb[(v * (SRGB_STEPS - 1) as f32 + 0.5) as usize];
        [byte(rgb[0]), byte(rgb[1]), byte(rgb[2])]
    }
}

/// Tone-maps a frame to SDR in place. `rgba` holds 8-bit RGBA pixels whose R, G and B are the HDR
/// signal as the decoder gave it (full range, not converted in any way); they become sRGB. Alpha
/// is left alone. Only for frames that still hold the HDR signal: Lumen's own frame readers
/// (`video_info::frame_at`, `ffmpeg::frame_jpeg`, `video_strip::strip`, `video_edit::grab_frame`)
/// already give tone-mapped frames, and RGB frames Media Foundation made of an HDR video without
/// `video_info::set_rgb_output` no longer hold the signal at all.
pub fn tonemap_rgba8(rgba: &mut [u8], hdr: Hdr) {
    let mapper = Mapper::new(hdr);
    let light = light_8(hdr.transfer);
    for p in rgba.chunks_exact_mut(4) {
        let out = mapper.map([light[p[0] as usize], light[p[1] as usize], light[p[2] as usize]]);
        p[..3].copy_from_slice(&out);
    }
}

/// Tone-maps a frame of 16-bit little-endian RGB (FFmpeg's `rgb48le`, the HDR signal in full
/// range) to opaque 8-bit sRGB RGBA.
pub fn tonemap_rgb48le(rgb48: &[u8], hdr: Hdr) -> Vec<u8> {
    let mapper = Mapper::new(hdr);
    let light = light_16(hdr.transfer);
    let mut out = vec![255u8; rgb48.len() / 6 * 4];
    for (p, o) in rgb48.chunks_exact(6).zip(out.chunks_exact_mut(4)) {
        let at = |i: usize| light[u16::from_le_bytes([p[i], p[i + 1]]) as usize];
        o[..3].copy_from_slice(&mapper.map([at(0), at(2), at(4)]));
    }
    out
}

/// [`tonemap_rgba8`] for a frame whose decoder made the R'G'B' from YCbCr with the wrong matrix:
/// `read_as` is the matrix it used, `matrix` the one the video has. The mistake is undone on the
/// signal first (it is linear there), so the colours are the video's own.
pub fn tonemap_rgba8_read_as(rgba: &mut [u8], read_as: YuvMatrix, matrix: YuvMatrix, hdr: Hdr) {
    if read_as == matrix {
        return tonemap_rgba8(rgba, hdr);
    }
    let mapper = Mapper::new(hdr);
    let light = light_16(hdr.transfer);
    let at = |signal: f32| light[(signal.clamp(0.0, 1.0) * 65535.0 + 0.5) as usize];
    let ((wr, wb), (kr, kb)) = (read_as.weights(), matrix.weights());
    let (wg, kg) = (1.0 - wr - wb, 1.0 - kr - kb);
    for p in rgba.chunks_exact_mut(4) {
        let (r, g, b) = (p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        // Back to the YCbCr the decoder had, then to R'G'B' the way the video means it.
        let y = wr * r + wg * g + wb * b;
        let (cb, cr) = ((b - y) / (2.0 * (1.0 - wb)), (r - y) / (2.0 * (1.0 - wr)));
        let r = y + 2.0 * (1.0 - kr) * cr;
        let b = y + 2.0 * (1.0 - kb) * cb;
        let g = (y - kr * r - kb * b) / kg;
        p[..3].copy_from_slice(&mapper.map([at(r), at(g), at(b)]));
    }
}

/// Test clips of the same picture as SDR, HDR10 and HLG, made with ffmpeg at test time, and what
/// tests of the frame readers compare.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::{nits_to_pq, Transfer, HLG_GAMMA, PEAK, SDR_WHITE};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// The sRGB colours of the clips' eight upright bars, left to right: mid-grey, the 75 % colour
    /// bars (yellow, cyan, green, magenta, red, blue) and a skin tone.
    pub(crate) const BARS: [[u8; 3]; 8] = [[128, 128, 128], [191, 191, 0], [0, 191, 191], [0, 191, 0], [191, 0, 191], [191, 0, 0], [0, 0, 191], [172, 120, 98]];

    pub(crate) fn srgb_decode(v: f32) -> f32 {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Linear BT.709 to linear BT.2020 (BT.2087).
    fn to_bt2020([r, g, b]: [f32; 3]) -> [f32; 3] {
        [0.6274 * r + 0.3293 * g + 0.0433 * b, 0.0691 * r + 0.9195 * g + 0.0114 * b, 0.0164 * r + 0.0880 * g + 0.8956 * b]
    }

    /// The HLG signal of scene light (BT.2100 OETF).
    pub(crate) fn scene_to_hlg(e: f32) -> f32 {
        if e <= 1.0 / 12.0 {
            (3.0 * e).sqrt()
        } else {
            0.178_832_77 * (12.0 * e - 0.284_668_92).ln() + 0.559_910_7
        }
    }

    /// An sRGB colour as an SDR picture inside an HDR one holds it: its light, with white at
    /// `white` cd/m2, as the PQ or HLG signal in BT.2020. In 0..=1.
    pub(crate) fn hdr_signal(srgb: [u8; 3], white: f32, transfer: Transfer) -> [f32; 3] {
        let light = to_bt2020(srgb.map(|c| srgb_decode(c as f32 / 255.0) * white));
        match transfer {
            Transfer::Pq => light.map(nits_to_pq),
            Transfer::Hlg => {
                // The inverse OOTF of a 1000 cd/m2 display (BT.2100), by the pixel's luminance.
                let luma = 0.2627 * light[0] + 0.6780 * light[1] + 0.0593 * light[2];
                let gain = if luma > 0.0 { (luma / PEAK).powf((1.0 - HLG_GAMMA) / HLG_GAMMA) / PEAK } else { 0.0 };
                light.map(|c| scene_to_hlg(c * gain))
            }
        }
    }

    /// One second of [`BARS`], 320x180 at 25 fps, without sound.
    pub(crate) struct Clips {
        /// H.264, BT.709.
        pub sdr: PathBuf,
        /// HEVC Main 10, PQ in BT.2020: the SDR picture with its white at 203 cd/m2.
        pub pq: PathBuf,
        /// The same as HLG, by BT.2100.
        pub hlg: PathBuf,
    }

    /// The clips in `dir`. `None` (with a note) when ffmpeg or its zscale filter, which makes the
    /// HDR versions, is not there.
    pub(crate) fn clips(dir: &Path) -> Option<Clips> {
        let Some(tools) = crate::ffmpeg::tools() else {
            eprintln!("skipped: ffmpeg not found");
            return None;
        };
        let filters = Command::new(&tools.ffmpeg).args(["-hide_banner", "-filters"]).output().unwrap();
        if !String::from_utf8_lossy(&filters.stdout).contains(" zscale ") {
            eprintln!("skipped: this ffmpeg has no zscale filter to make the HDR clips with");
            return None;
        }
        // The bars as RGB, so their colours are exact whatever the YUV matrix.
        let mut picture = String::new();
        for (i, [r, g, b]) in BARS.iter().enumerate() {
            picture += &format!("color=c=0x{r:02X}{g:02X}{b:02X}:s=40x180:r=25:d=1,format=gbrp[b{i}];");
        }
        picture += &(0..BARS.len()).map(|i| format!("[b{i}]")).collect::<String>();
        picture += &format!("hstack=inputs={}", BARS.len());
        let make = |name: &str, convert: &str, codec: &[&str]| {
            let out = dir.join(name);
            let source = format!("{picture},{convert}");
            let mut args = vec!["-f", "lavfi", "-i", &source];
            args.extend(codec);
            args.extend(["-an", out.to_str().unwrap()]);
            ffmpeg(&args);
            out
        };
        let x265 = |transfer: &str| format!("log-level=error:colorprim=bt2020:transfer={transfer}:colormatrix=bt2020nc");
        let hevc = |transfer: &str| ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "12", "-x265-params", &x265(transfer), "-tag:v", "hvc1"].map(str::to_string);
        // The HDR10 clip holds the light an sRGB screen shows, its white at 203 cd/m2; zscale
        // (zimg) works it out, independently of this module.
        let pq = hevc("smpte2084");
        let pq = make(
            "pq.mp4",
            "zscale=min=gbr:rin=full:pin=bt709:tin=iec61966-2-1:m=bt2020nc:r=limited:p=bt2020:t=smpte2084:npl=203,format=yuv420p10le",
            &pq.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        // zscale's HLG applies the system gamma to each channel by itself, which BT.2100 does not
        // (it goes by the pixel's luminance), so the HLG clip's signal is worked out here and
        // ffmpeg only makes YCbCr of it.
        let mut frame = Vec::with_capacity(320 * 180 * 6);
        for _ in 0..180 {
            for bar in BARS {
                for _ in 0..40 {
                    frame.extend(hdr_signal(bar, SDR_WHITE, Transfer::Hlg).iter().flat_map(|c| ((c * 65535.0).round() as u16).to_le_bytes()));
                }
            }
        }
        let raw = dir.join("hlg.raw");
        std::fs::write(&raw, frame).unwrap();
        let hlg = dir.join("hlg.mp4");
        let mut args = vec!["-f", "rawvideo", "-pixel_format", "rgb48le", "-video_size", "320x180", "-framerate", "25", "-i", raw.to_str().unwrap()];
        args.extend(["-vf", "loop=loop=24:size=1,format=gbrp16le,zscale=min=gbr:rin=full:m=bt2020nc:r=limited,format=yuv420p10le"]);
        let codec = hevc("arib-std-b67");
        args.extend(codec.iter().map(String::as_str));
        args.extend(["-an", hlg.to_str().unwrap()]);
        ffmpeg(&args);
        Some(Clips {
            sdr: make(
                "sdr.mp4",
                "zscale=min=gbr:rin=full:pin=bt709:tin=bt709:m=bt709:r=limited:p=bt709:t=bt709,format=yuv420p",
                &["-c:v", "libx264", "-preset", "ultrafast", "-crf", "12"],
            ),
            pq,
            hlg,
        })
    }

    /// Runs `ffmpeg <args>`, which must succeed.
    pub(crate) fn ffmpeg(args: &[&str]) {
        let done = Command::new(&crate::ffmpeg::tools().unwrap().ffmpeg).args(["-nostdin", "-v", "error", "-y"]).args(args).output().unwrap();
        assert!(done.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    }

    /// The mean colour of each bar in a frame of a clip, whatever its size.
    pub(crate) fn bars(frame: &image::RgbaImage) -> [[u8; 3]; 8] {
        let (w, h) = (frame.width() as f32, frame.height() as f32);
        std::array::from_fn(|bar| {
            let centre = (bar as f32 + 0.5) * w / BARS.len() as f32;
            let (x0, x1) = ((centre - w / 48.0) as u32, (centre + w / 48.0) as u32);
            let (y0, y1) = ((h * 0.2) as u32, (h * 0.8) as u32);
            let mut sum = [0u32; 3];
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let p = frame.get_pixel(x, y);
                    for c in 0..3 {
                        sum[c] += p[c] as u32;
                    }
                }
            }
            let n = (y1 - y0 + 1) * (x1 - x0 + 1);
            sum.map(|v| ((v + n / 2) / n) as u8)
        })
    }

    /// The largest difference of any channel of any bar.
    pub(crate) fn distance(a: &[[u8; 3]; 8], b: &[[u8; 3]; 8]) -> i32 {
        a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{hdr_signal, scene_to_hlg, srgb_decode};
    use super::*;

    const PQ: Hdr = Hdr { transfer: Transfer::Pq, primaries: Primaries::Bt2020 };
    const HLG: Hdr = Hdr { transfer: Transfer::Hlg, primaries: Primaries::Bt2020 };

    fn map_16(signal: [f32; 3], hdr: Hdr) -> [u8; 3] {
        let bytes: Vec<u8> = signal.iter().flat_map(|c| ((c * 65535.0).round() as u16).to_le_bytes()).collect();
        let out = tonemap_rgb48le(&bytes, hdr);
        assert_eq!(out[3], 255);
        [out[0], out[1], out[2]]
    }

    fn map_8(signal: [f32; 3], hdr: Hdr) -> [u8; 3] {
        let mut px = [(signal[0] * 255.0).round() as u8, (signal[1] * 255.0).round() as u8, (signal[2] * 255.0).round() as u8, 77];
        tonemap_rgba8(&mut px, hdr);
        assert_eq!(px[3], 77, "alpha is left alone");
        [px[0], px[1], px[2]]
    }

    fn close(a: [u8; 3], b: [u8; 3], tolerance: i32) -> bool {
        a.iter().zip(&b).all(|(x, y)| (*x as i32 - *y as i32).abs() <= tolerance)
    }

    #[test]
    fn pq_and_hlg_follow_their_standards() {
        // ST 2084 landmarks.
        assert!((pq_to_nits(0.508_078) - 100.0).abs() < 0.2);
        assert!((pq_to_nits(0.751_827) - 1000.0).abs() < 2.0);
        assert!((pq_to_nits(1.0) - 10000.0).abs() < 1.0);
        assert_eq!(pq_to_nits(0.0), 0.0);
        for nits in [0.01f32, 1.0, 48.0, 203.0, 1000.0, 4000.0] {
            assert!((pq_to_nits(nits_to_pq(nits)) / nits - 1.0).abs() < 0.002, "{nits}");
        }
        // BT.2100: half signal is a twelfth of the scene's light, full signal all of it; 75 % is
        // reference white, 203 cd/m2 on a 1000 cd/m2 display.
        assert!((hlg_to_scene(0.5) - 1.0 / 12.0).abs() < 1e-6);
        assert!((hlg_to_scene(1.0) - 1.0).abs() < 1e-4);
        assert!((PEAK * hlg_to_scene(0.75).powf(HLG_GAMMA) - 203.0).abs() < 1.5);
        for e in [0.001f32, 0.05, 0.2, 0.9] {
            assert!((hlg_to_scene(scene_to_hlg(e)) / e - 1.0).abs() < 0.001, "{e}");
        }
    }

    #[test]
    fn names_say_what_is_hdr() {
        assert_eq!(Hdr::from_names(Some("smpte2084"), Some("bt2020")), Some(PQ));
        assert_eq!(Hdr::from_names(Some("arib-std-b67"), Some("bt2020")), Some(HLG));
        assert_eq!(Hdr::from_names(Some("smpte2084"), None), Some(PQ));
        assert_eq!(Hdr::from_names(Some("smpte2084"), Some("smpte432")).map(|h| h.primaries), Some(Primaries::P3));
        assert_eq!(Hdr::from_names(Some("smpte2084"), Some("bt709")).map(|h| h.primaries), Some(Primaries::Bt709));
        // SDR, whatever its primaries.
        assert_eq!(Hdr::from_names(Some("bt709"), Some("bt709")), None);
        assert_eq!(Hdr::from_names(Some("bt2020-10"), Some("bt2020")), None);
        assert_eq!(Hdr::from_names(None, Some("bt2020")), None);
    }

    #[test]
    fn colours_below_the_knee_come_back_as_graded() {
        // Mid-greys, skin, and saturated colours of an SDR picture at 203 cd/m2 white.
        let colours = [[0, 0, 0], [30, 30, 30], [128, 128, 128], [170, 170, 170], [176, 40, 30], [20, 150, 60], [25, 40, 170], [170, 160, 20], [172, 120, 98]];
        for hdr in [PQ, HLG] {
            for srgb in colours {
                let signal = hdr_signal(srgb, SDR_WHITE, hdr.transfer);
                let deep = map_16(signal, hdr);
                assert!(close(deep, srgb, 1), "{hdr:?} {srgb:?} came back as {deep:?} from 16 bits");
                // Eight bits of signal are coarser: a step of PQ is two to three of sRGB.
                let coarse = map_8(signal, hdr);
                assert!(close(coarse, srgb, 6), "{hdr:?} {srgb:?} came back as {coarse:?} from 8 bits");
            }
        }
    }

    #[test]
    fn the_untouched_signal_is_washed_out() {
        // What a preview showed before: the PQ signal as if it were sRGB.
        let red = hdr_signal([176, 40, 30], SDR_WHITE, Transfer::Pq).map(|c| (c * 255.0).round() as u8);
        assert!(!close(red, [176, 40, 30], 40), "{red:?}");
        let grey = hdr_signal([128, 128, 128], SDR_WHITE, Transfer::Pq).map(|c| (c * 255.0).round() as u8);
        assert!(!close(grey, [128, 128, 128], 15), "{grey:?}");
        let white = hdr_signal([255, 255, 255], SDR_WHITE, Transfer::Pq).map(|c| (c * 255.0).round() as u8);
        assert!(!close(white, [255, 255, 255], 100), "{white:?}");
    }

    #[test]
    fn highlights_roll_off_to_white_without_clipping_early() {
        let grey = |nits: f32| map_16([nits_to_pq(nits); 3], PQ)[0];
        // SDR white keeps room above it; the film's peak is white; brighter stays white.
        assert!((225..=232).contains(&grey(203.0)), "{}", grey(203.0));
        assert!(grey(400.0) > grey(203.0) + 10 && grey(400.0) < 255, "{}", grey(400.0));
        assert_eq!(grey(1000.0), 255);
        assert_eq!(grey(4000.0), 255);
        assert_eq!(grey(0.0), 0);
        // Brighter light never comes out darker, from black to the top of the signal.
        let mut last = 0;
        for code in 0..=1023u32 {
            let v = map_16([code as f32 / 1023.0; 3], PQ)[0];
            assert!(v >= last, "code {code}: {v} after {last}");
            last = v;
        }
        let mut last = 0;
        for code in 0..=255u32 {
            let v = map_8([code as f32 / 255.0; 3], HLG)[0];
            assert!(v >= last, "HLG code {code}: {v} after {last}");
            last = v;
        }
        // HLG's reference white sits where PQ's does, and its peak is white.
        assert!((grey(203.0) as i32 - map_16([0.75; 3], HLG)[0] as i32).abs() <= 2);
        assert_eq!(map_16([1.0; 3], HLG), [255, 255, 255]);
    }

    #[test]
    fn a_bright_colour_keeps_its_hue() {
        // A saturated orange at 600 cd/m2: rolled off, yet the same colour (the channels keep
        // their proportions in linear light) and nothing clips.
        let srgb = [255u8, 120, 30];
        let out = map_16(hdr_signal(srgb, 600.0, Transfer::Pq), PQ);
        assert!(out[0] > 235 && out[0] < 255, "{out:?}");
        let linear = |c: [u8; 3]| c.map(|v| srgb_decode(v as f32 / 255.0));
        let (a, b) = (linear(srgb), linear(out));
        assert!((a[1] / a[0] - b[1] / b[0]).abs() < 0.01, "{out:?}");
        assert!((a[2] / a[0] - b[2] / b[0]).abs() < 0.01, "{out:?}");
    }

    #[test]
    fn colours_outside_bt709_clip_to_its_edge() {
        // Pure BT.2020 green has no red or blue in BT.709.
        let out = map_16([0.0, nits_to_pq(60.0), 0.0], PQ);
        assert_eq!((out[0], out[2]), (0, 0));
        assert!(out[1] > 100);
        // P3 and BT.709 signals are read by their own primaries.
        let p3 = Hdr { transfer: Transfer::Pq, primaries: Primaries::P3 };
        let bt709 = Hdr { transfer: Transfer::Pq, primaries: Primaries::Bt709 };
        let grey = [nits_to_pq(44.0); 3];
        assert_eq!(map_16(grey, p3), map_16(grey, PQ));
        assert_eq!(map_16(grey, bt709), map_16(grey, PQ));
        let red = [nits_to_pq(40.0), nits_to_pq(4.0), nits_to_pq(4.0)];
        let (wide, mid, narrow) = (map_16(red, PQ), map_16(red, p3), map_16(red, bt709));
        assert!(wide[0] > mid[0] && mid[0] > narrow[0], "{wide:?} {mid:?} {narrow:?}");
    }

    #[test]
    fn whole_frames_are_mapped() {
        let signal = hdr_signal([128, 128, 128], SDR_WHITE, Transfer::Pq);
        let code = (signal[0] * 255.0).round() as u8;
        let mut frame: Vec<u8> = [code, code, code, 255].repeat(6);
        tonemap_rgba8(&mut frame, PQ);
        assert!(frame.chunks_exact(4).all(|p| close([p[0], p[1], p[2]], [128; 3], 6) && p[3] == 255));
        // A cut-off last pixel is dropped, not read past.
        let deep: Vec<u8> = ((signal[0] * 65535.0).round() as u16).to_le_bytes().repeat(3 * 5);
        assert_eq!(tonemap_rgb48le(&deep[..deep.len() - 2], PQ).len(), 4 * 4);
    }

    #[test]
    fn a_frame_read_with_the_wrong_matrix_is_set_right() {
        // The R'G'B' a decoder makes when it reads YCbCr of matrix `of` with matrix `with`.
        let misread = |signal: [f32; 3], of: YuvMatrix, with: YuvMatrix| {
            let ((kr, kb), (wr, wb)) = (of.weights(), with.weights());
            let y = kr * signal[0] + (1.0 - kr - kb) * signal[1] + kb * signal[2];
            let (cb, cr) = ((signal[2] - y) / (2.0 * (1.0 - kb)), (signal[0] - y) / (2.0 * (1.0 - kr)));
            let (r, b) = (y + 2.0 * (1.0 - wr) * cr, y + 2.0 * (1.0 - wb) * cb);
            [r, (y - wr * r - wb * b) / (1.0 - wr - wb), b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
        };
        for hdr in [PQ, HLG] {
            for srgb in [[0u8, 191, 0], [191, 0, 191], [0, 0, 191], [172, 120, 98], [128, 128, 128]] {
                let wrong = misread(hdr_signal(srgb, SDR_WHITE, hdr.transfer), YuvMatrix::Bt2020, YuvMatrix::Bt601);
                let mut px = [wrong[0], wrong[1], wrong[2], 255];
                tonemap_rgba8_read_as(&mut px, YuvMatrix::Bt601, YuvMatrix::Bt2020, hdr);
                assert!(close([px[0], px[1], px[2]], srgb, 6), "{hdr:?} {srgb:?} came back as {px:?}");
            }
            // Left as the decoder gave it, a saturated green is well off.
            let wrong = misread(hdr_signal([0, 191, 0], SDR_WHITE, hdr.transfer), YuvMatrix::Bt2020, YuvMatrix::Bt601);
            let mut px = [wrong[0], wrong[1], wrong[2], 255];
            tonemap_rgba8(&mut px, hdr);
            assert!(!close([px[0], px[1], px[2]], [0, 191, 0], 12), "{hdr:?}: {px:?}");
        }
        // The same matrix twice is the plain function.
        let (mut a, mut b) = ([90u8, 120, 60, 255], [90u8, 120, 60, 255]);
        tonemap_rgba8_read_as(&mut a, YuvMatrix::Bt709, YuvMatrix::Bt709, PQ);
        tonemap_rgba8(&mut b, PQ);
        assert_eq!(a, b);
    }

    /// `cargo test --release --lib tonemap_speed -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn tonemap_speed() {
        for (w, h) in [(240usize, 136usize), (480, 270), (3840, 2160)] {
            for hdr in [PQ, HLG] {
                let mut frame: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect();
                let deep: Vec<u8> = (0..w * h * 6).map(|i| (i * 31 % 251) as u8).collect();
                tonemap_rgba8(&mut frame, hdr);
                let t = std::time::Instant::now();
                tonemap_rgba8(&mut frame, hdr);
                let eight = t.elapsed();
                let t = std::time::Instant::now();
                let out = tonemap_rgb48le(&deep, hdr);
                println!("{w}x{h} {:?}: 8-bit {eight:?}, 16-bit {:?} ({} bytes)", hdr.transfer, t.elapsed(), out.len());
            }
        }
    }
}
