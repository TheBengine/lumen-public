// The rows of the sound info panel (I), from Rust's reading of the file and its analysis.
import type { MediaProbe } from "../lib/api";
import type { AudioAnalysis, AudioInfo } from "../lib/types";
import { codecLabel, probeSections } from "../viewer/player/labels";
import { clock, describeAudio, sizeText } from "./audioModel";

export interface AudioInfoRow {
  label: string;
  value: string;
}
export interface AudioInfoSection {
  title: string;
  rows: AudioInfoRow[];
}

const rows = (pairs: [string, string | null | undefined | false][]): AudioInfoRow[] =>
  pairs.filter((p): p is [string, string] => !!p[1]).map(([label, value]) => ({ label, value }));

const of = (n: number | null | undefined, total: number | null | undefined) => (n ? (total ? `${n} of ${total}` : String(n)) : null);
const db = (v: number | null | undefined, unit: string) => (v === null || v === undefined || !Number.isFinite(v) ? null : `${v > 0 ? "+" : ""}${v.toFixed(1)} ${unit}`);
const gain = (g: number | null, p: number | null) => (g === null ? null : `${db(g, "dB")}${p !== null ? `, peak ${p.toFixed(3)}` : ""}`);

/** File, Tags, Loudness; empty sections are left out. */
export function audioInfoSections(info: AudioInfo | null, analysis: AudioAnalysis | null, bytes: number | null): AudioInfoSection[] {
  const i = info ?? analysis?.info ?? null;
  if (!i) return [];
  const t = info?.tags ?? null;
  const seconds = analysis?.duration ?? (i.frames && i.sampleRate ? i.frames / i.sampleRate : null);
  const exact = !!analysis || !!i.framesExact;
  const out: AudioInfoSection[] = [
    {
      title: "File",
      rows: rows([
        ["Format", describeAudio(i)],
        ["Quality", i.lossless ? "Lossless" : "Lossy"],
        ["Length", seconds !== null ? `${exact ? "" : "About "}${clock(seconds)}` : null],
        ["Size", bytes !== null && bytes > 0 ? sizeText(bytes) : null],
        ["Encoder", t?.encoder],
      ]),
    },
  ];
  if (t) {
    out.push({
      title: "Tags",
      rows: rows([
        ["Title", t.title],
        ["Artist", t.artist],
        ["Album artist", t.albumArtist !== t.artist ? t.albumArtist : null],
        ["Album", t.album],
        ["Track", of(t.track, t.trackTotal)],
        ["Disc", of(t.disc, t.discTotal)],
        ["Year", t.year ? String(t.year) : null],
        ["Genre", t.genre],
        ["Composer", t.composer],
        ["Comment", t.comment],
        ["Pictures", t.pictures > 0 ? String(t.pictures) : null],
      ]),
    });
  }
  const rg = t?.replayGain;
  out.push({
    title: "Loudness",
    rows: rows([
      ["Integrated", analysis ? (analysis.loudness === null ? "Silent" : `${analysis.loudness.toFixed(1)} LUFS`) : null],
      ["Peak", analysis ? (db(analysis.peakDb, "dBFS") ?? "Silent") : null],
      ["True peak", analysis ? db(analysis.truePeakDb, "dBTP") : null],
      ["Track gain", rg ? gain(rg.trackGainDb, rg.trackPeak) : null],
      ["Album gain", rg ? gain(rg.albumGainDb, rg.albumPeak) : null],
    ]),
  });
  return out.filter((s) => s.rows.length > 0);
}

/**
 * Adds FFmpeg's reading (when it is installed) to the sections: the chapter count and the codec
 * profile in File, every sound track when there are several (as the video info lists them), and
 * subtitles (lyrics tracks in MKA).
 */
export function withProbe(sections: AudioInfoSection[], probe: MediaProbe | null): AudioInfoSection[] {
  if (!probe || sections.length === 0) return sections;
  const out = sections.map((s) => ({ ...s, rows: [...s.rows] }));
  const file = out.find((s) => s.title === "File");
  if (file) {
    const one = probe.audio.length === 1 ? probe.audio[0] : null;
    if (one?.profile) file.rows.splice(1, 0, { label: "Codec", value: `${codecLabel(one.codec, one.profile)} · ${one.profile}` });
    if (probe.chapters.length > 0) file.rows.push({ label: "Chapters", value: String(probe.chapters.length) });
  }
  // From the probe's own sections: "Sound 1 (default)", "Sound 2", … and "Subtitles".
  const extra = probeSections(probe, null).filter((s) => (probe.audio.length > 1 && s.title.startsWith("Sound ")) || s.title === "Subtitles");
  const at = file ? out.indexOf(file) + 1 : 0;
  out.splice(at, 0, ...extra);
  return out;
}
