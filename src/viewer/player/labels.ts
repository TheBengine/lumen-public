// How the player names sound tracks, subtitles and the details of a media file.
import type { MediaProbe, ProbeAudio, ProbeSubtitle, VideoInfo } from "../../lib/api";
import { formatDuration } from "../../grid/duration";
import { bytesText } from "../photoInfo";

/** A two-letter code for "dan", "ger", "en-US"; null for "und" and empty codes. */
export function normLang(code: string | null | undefined): string | null {
  if (!code) return null;
  const c = code.trim();
  if (!c || c.toLowerCase() === "und" || c.toLowerCase() === "zxx" || c.toLowerCase() === "mul") return null;
  try {
    return new Intl.Locale(c).language.toLowerCase();
  } catch {
    // Not a language tag (a free-form label such as "Danish"): compared as it is.
    return c.toLowerCase();
  }
}

const capitalize = (s: string) => (s ? s[0].toLocaleUpperCase() + s.slice(1) : s);

/** The language in its own words, capitalised: "Dansk", "English", "Deutsch"; null when unknown. */
export function languageLabel(code: string | null | undefined): string | null {
  const lang = normLang(code);
  if (!lang) return null;
  try {
    const own = new Intl.DisplayNames([lang], { type: "language" }).of(lang);
    if (own && own.toLowerCase() !== lang) return capitalize(own);
  } catch {
    // Unknown to Intl: the code itself below.
  }
  return code ? capitalize(code) : null;
}

const key = (codec: string) => codec.toLowerCase().replace(/[^a-z0-9]/g, "");

/** "Dolby Digital Plus", "DTS-HD MA", "AAC" for a codec and its profile. */
export function codecLabel(codec: string, profile: string | null = null): string {
  const k = key(codec);
  const p = profile ?? "";
  if (k === "eac3" || k === "ec3") return "Dolby Digital Plus";
  if (k === "ac3") return "Dolby Digital";
  if (k === "truehd" || k === "mlp") return k === "mlp" ? "MLP" : "Dolby TrueHD";
  if (k.startsWith("dts") || k === "dca") {
    if (/x/i.test(p) && /dts:?x/i.test(p)) return "DTS:X";
    if (/ma/i.test(p) && /hd/i.test(p)) return "DTS-HD MA";
    if (/hra|high res/i.test(p)) return "DTS-HD HRA";
    if (/express/i.test(p)) return "DTS Express";
    return "DTS";
  }
  if (k.startsWith("pcm")) return "PCM";
  const named: Record<string, string> = { aac: "AAC", mp3: "MP3", opus: "Opus", vorbis: "Vorbis", flac: "FLAC", alac: "ALAC", mp2: "MP2", wmapro: "WMA Pro" };
  return named[k] ?? codec;
}

/** ffprobe layouts that have a name of their own; the numbered ones ("5.1(side)") are read below. */
const NAMED_LAYOUTS: Record<string, string> = {
  mono: "Mono",
  stereo: "Stereo",
  downmix: "Stereo downmix",
  quad: "Quad",
  "quad(side)": "Quad",
};

/**
 * "Mono", "Stereo", "5.1", "7.1", "Quad" for a stream's channels and its ffprobe layout. A numbered
 * layout is named by its number alone ("5.1(side)" and "5.1(back)" are both 5.1, "7.1(wide)" is 7.1);
 * a layout without a common name keeps it, once: "6 channels (hexagonal)", "4 channels (FL+FR+LFE+BC)"
 * (ffprobe's own wording for a layout it has no name for). One channel is always "Mono".
 */
export function channelsLabel(channels: number, layout: string | null = null): string {
  const raw = layout?.trim() ?? "";
  const l = raw.toLowerCase();
  // mpv: "unknown6" until the sound is decoded.
  const known = /^(unknown\d*)?$/.test(l) ? null : l;
  if (known) {
    const named = NAMED_LAYOUTS[known] ?? /^(\d+\.\d+(?:\.\d+)?)(?:\([a-z-]+\))?$/.exec(known)?.[1];
    if (named) return named;
  }
  if (channels === 1) return "Mono";
  // ffprobe describes an unnamed layout by its count, with the channels when it knows them:
  // "6 channels", "4 channels (FL+FR+LFE+BC)". The count is said here once, from the stream.
  const counted = /^\d+ channels?(?:\s*\((.+)\))?$/i.exec(raw);
  const detail = counted ? (counted[1]?.trim() ?? null) : known ? raw : null;
  if (detail) return `${channels} channels (${detail})`;
  if (channels === 2) return "Stereo";
  if (channels === 6) return "5.1";
  if (channels === 8) return "7.1";
  return `${channels} channels`;
}

/** The channels inside a phrase: "AAC stereo", "Dolby Digital Plus 5.1". */
const channelsInline = (label: string) => (/^[A-Z][a-z]/.test(label) ? label[0].toLowerCase() + label.slice(1) : label);

export const ATMOS_TEXT = "Atmos (5.1/7.1 bed)";

/** "Dolby Digital Plus 5.1": the codec and channels, as in the preparing note. */
export const soundName = (a: ProbeAudio) => `${codecLabel(a.codec, a.profile)} ${channelsInline(channelsLabel(a.channels, a.layout))}`;

/**
 * "English · Dolby Digital Plus 5.1 · Atmos (5.1/7.1 bed)", "Dansk · AAC stereo"; a title that says
 * more than the language and codec ("Commentary") comes last.
 */
export function audioTrackLabel(a: ProbeAudio): string {
  const lang = languageLabel(a.language);
  const parts = [lang ?? `Track ${a.order + 1}`, soundName(a)];
  if (a.atmos) parts.push(ATMOS_TEXT);
  const title = a.title?.trim();
  if (title && !redundantTitle(title, [lang, codecLabel(a.codec, a.profile), a.codec])) parts.push(title);
  return parts.join(" · ");
}

/** The on-screen note when the viewer picks a sound track: "Sound: Dansk · AAC stereo". */
export const soundTrackOsd = (label: string) => `Sound: ${label}`;

/** The on-screen note when the viewer picks subtitles: "Subtitles: English (built-in)", "Subtitles off". */
export const subtitleOsd = (label: string | null) => (label === null ? "Subtitles off" : `Subtitles: ${label}`);

/** A track title that only repeats what the label already says ("English", "English DD+ 5.1"). */
function redundantTitle(title: string, said: (string | null)[]): boolean {
  const t = title.toLowerCase();
  if (/^(track|stereo|surround|audio|sound|main)?\s*\d*$/i.test(title)) return true;
  return said.some((s) => !!s && t.includes(s.toLowerCase())) || /\b(dd\+?|ddp|dts|aac|ac-?3|e-?ac-?3|truehd|atmos|flac)\b/i.test(title);
}

/** "English (built-in)", "Dansk (built-in) · forced". */
export function embeddedSubLabel(s: ProbeSubtitle): string {
  const lang = languageLabel(s.language);
  const title = s.title?.trim();
  const name = lang ?? title ?? `Track ${s.order + 1}`;
  const extra = lang && title && !title.toLowerCase().includes(lang.toLowerCase()) && !/^(forced|full|default)$/i.test(title) ? ` · ${title}` : "";
  return `${name} (built-in)${s.forced ? " · forced" : ""}${extra}`;
}

/** A subtitle file's name in the menu: its language, else its label. */
export const externalSubLabel = (s: { label: string; lang: string | null }) => (s.lang ? (languageLabel(s.lang) ?? s.label) : s.label);

/**
 * Which entry of the element's `audioTracks` plays audio stream `order`: the same position when the
 * webview lists every stream, the position among playable streams when it lists only those.
 */
export function nativeTrackIndex(audio: ProbeAudio[], order: number, nativeCount: number): number | null {
  if (nativeCount <= 0) return null;
  if (nativeCount === audio.length) return order < nativeCount ? order : null;
  const playable = audio.filter((a) => a.webPlayable);
  if (nativeCount === playable.length) {
    const i = playable.findIndex((a) => a.order === order);
    return i >= 0 ? i : null;
  }
  return null;
}

/** The stream a file plays first: the one marked default, else the first. */
export const defaultAudio = (audio: ProbeAudio[]): ProbeAudio | undefined => audio.find((a) => a.isDefault) ?? audio[0];

/**
 * Without FFmpeg, Windows only names the first sound stream: the codec to mention in "This sound
 * (…) needs FFmpeg" when the webview stays silent on it; null when it plays (or isn't known).
 */
export function silentCodec(mfCodec: string | null | undefined): string | null {
  if (!mfCodec) return null;
  const c = mfCodec.toLowerCase();
  if (c.includes("dolby digital plus")) return "Dolby Digital Plus";
  if (c.includes("dolby digital") || c.includes("ac-3") || c === "ac3") return "Dolby Digital";
  if (c.includes("truehd") || c === "mlp") return "Dolby TrueHD";
  if (c.includes("dts")) return "DTS";
  return null;
}

/** "24.5 Mbit/s", "640 kbit/s". */
export function bitrateText(bps: number | null | undefined): string | null {
  if (!bps || !Number.isFinite(bps) || bps <= 0) return null;
  if (bps >= 1e6) return `${Number((bps / 1e6).toFixed(1))} Mbit/s`;
  return `${Math.round(bps / 1e3)} kbit/s`;
}

const fpsText = (fps: number) => `${Number(fps.toFixed(3))} fps`;
const aspectText = (ar: number) => {
  const known: [number, string][] = [[16 / 9, "16:9"], [4 / 3, "4:3"], [2.35, "2.35:1"], [2.39, "2.39:1"], [1.85, "1.85:1"], [21 / 9, "21:9"], [1, "1:1"], [9 / 16, "9:16"]];
  const hit = known.find(([v]) => Math.abs(v - ar) < 0.01);
  return hit ? hit[1] : `${ar.toFixed(2)}:1`;
};

/** Small badges for the movie-mode bar: "4K", "HDR10", "10-bit", "Atmos", "7.1". */
export function mediaBadges(p: MediaProbe): string[] {
  const out: string[] = [];
  const v = p.video;
  if (v) {
    if (v.width >= 3200 || v.height >= 2000) out.push("4K");
    if (v.hdr) out.push(v.hdr);
    if (v.bitDepth && v.bitDepth >= 10) out.push(`${v.bitDepth}-bit`);
  }
  if (p.audio.some((a) => a.atmos)) out.push("Atmos");
  const most = Math.max(0, ...p.audio.map((a) => a.channels));
  if (most >= 8) out.push("7.1");
  else if (most >= 6) out.push("5.1");
  return out;
}

export interface InfoRow {
  label: string;
  value: string;
}
export interface InfoSection {
  title: string;
  rows: InfoRow[];
}

function rowsOf(pairs: [string, string | null | undefined | false][]): InfoRow[] {
  return pairs.filter((p): p is [string, string] => !!p[1]).map(([label, value]) => ({ label, value }));
}

/** HDR text with the honest Dolby Vision caveats; `film`: it plays in the film engine, which decodes it. */
export function hdrText(hdr: string, dvProfile: number | null, film = false): string {
  if (hdr !== "Dolby Vision") return hdr;
  if (film) return dvProfile ? `Dolby Vision profile ${dvProfile}` : hdr;
  if (dvProfile === 5) return "Dolby Vision profile 5 (colours look wrong here: the webview has no Dolby Vision decoder)";
  if (dvProfile === 8) return "Dolby Vision profile 8 (plays as HDR10)";
  return dvProfile ? `Dolby Vision profile ${dvProfile}` : "Dolby Vision";
}

/** The info panel's sections for a probed file; `film`: videos play in the film engine. */
export function probeSections(p: MediaProbe, bytes: number | null, film = false): InfoSection[] {
  const out: InfoSection[] = [];
  out.push({
    title: "File",
    rows: rowsOf([
      ["Container", p.container],
      ["Duration", p.duration ? formatDuration(p.duration) : null],
      ["Size", bytes ? bytesText(bytes) : null],
      ["Bit rate", bitrateText(p.bitrate)],
      ["Chapters", p.chapters.length ? String(p.chapters.length) : null],
    ]),
  });
  const v = p.video;
  if (v) {
    out.push({
      title: "Video",
      rows: rowsOf([
        ["Codec", v.profile ? `${v.codec} · ${v.profile}` : v.codec],
        ["Resolution", `${v.width} × ${v.height}`],
        ["Display aspect", v.displayAspect ? aspectText(v.displayAspect) : null],
        ["Frame rate", v.fps ? fpsText(v.fps) : null],
        ["Bit depth", v.bitDepth ? `${v.bitDepth}-bit` : null],
        ["HDR", v.hdr ? hdrText(v.hdr, v.dolbyVisionProfile, film) : null],
        ["Bit rate", bitrateText(v.bitrate)],
        ["Plays here", film || v.webPlayable ? "Yes" : "After conversion"],
      ]),
    });
  }
  p.audio.forEach((a) => {
    out.push({
      title: `Sound ${a.order + 1}${a.isDefault && p.audio.length > 1 ? " (default)" : ""}`,
      rows: rowsOf([
        ["Language", languageLabel(a.language)],
        ["Title", a.title],
        ["Codec", a.profile ? `${codecLabel(a.codec, a.profile)} · ${a.profile}` : codecLabel(a.codec)],
        ["Channels", channelsLabel(a.channels, a.layout)],
        ["Atmos", a.atmos ? ATMOS_TEXT : null],
        ["Sample rate", a.sampleRate ? `${Number((a.sampleRate / 1000).toFixed(1))} kHz` : null],
        ["Bit rate", bitrateText(a.bitrate)],
        ["Plays here", film || a.webPlayable ? "Yes" : "Converted with FFmpeg when chosen"],
      ]),
    });
  });
  if (p.subtitles.length > 0) {
    out.push({
      title: "Subtitles",
      rows: p.subtitles.map((s) => ({
        label: languageLabel(s.language) ?? s.title ?? `Track ${s.order + 1}`,
        value: [s.codec, s.forced ? "forced" : "", s.isDefault ? "default" : "", s.text ? "" : film ? "picture" : "picture (not shown)"].filter(Boolean).join(" · "),
      })),
    });
  }
  return out;
}

/** The info panel's sections from Windows' own reading (no FFmpeg). */
export function videoInfoSections(i: VideoInfo): InfoSection[] {
  const out: InfoSection[] = [
    {
      title: "File",
      rows: rowsOf([
        ["Duration", i.duration ? formatDuration(i.duration) : null],
        ["Size", bytesText(i.bytes)],
        ["Bit rate", bitrateText(i.bitrate)],
      ]),
    },
  ];
  if (i.videoCodec) {
    out.push({
      title: "Video",
      rows: rowsOf([
        ["Codec", i.videoCodec],
        ["Resolution", i.width && i.height ? `${i.width} × ${i.height}` : null],
        ["Frame rate", i.fps ? fpsText(i.fps) : null],
        ["HDR", i.hdr],
        ["Rotation", i.rotation ? `${i.rotation}°` : null],
        ["Bit rate", bitrateText(i.videoBitrate)],
      ]),
    });
  }
  if (i.audioCodec) {
    out.push({
      title: "Sound",
      rows: rowsOf([
        ["Codec", i.audioCodec],
        ["Channels", i.channels ? channelsLabel(i.channels) : null],
        ["Sample rate", i.sampleRate ? `${Number((i.sampleRate / 1000).toFixed(1))} kHz` : null],
        ["Bit rate", bitrateText(i.audioBitrate)],
      ]),
    });
  }
  return out;
}
