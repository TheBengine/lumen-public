// The film engine's track list in the shapes the player's labels already know.
import type { ProbeAudio, ProbeChapter, ProbeSubtitle } from "../../lib/api";
import { audioTrackLabel, embeddedSubLabel, languageLabel, normLang } from "../player/labels";

/** One entry of mpv's `track-list`. */
export interface FilmTrack {
  id: number;
  type: "video" | "audio" | "sub";
  title?: string;
  lang?: string;
  codec?: string;
  "codec-profile"?: string;
  default?: boolean;
  forced?: boolean;
  selected?: boolean;
  external?: boolean;
  "external-filename"?: string;
  "demux-channel-count"?: number;
  "demux-channels"?: string;
  "demux-samplerate"?: number;
  "ff-index"?: number;
}

export interface TrackOption {
  key: string;
  label: string;
  lang: string | null;
}

/** "Commentary" tracks never set the language of the next film. */
const isCommentary = (title: string | undefined) => /comment|kommentar/i.test(title ?? "");

export function audioOptions(tracks: FilmTrack[]): (TrackOption & { id: number })[] {
  return tracks
    .filter((t) => t.type === "audio")
    .map((t, order) => {
      const a: ProbeAudio = {
        index: t["ff-index"] ?? order,
        order,
        codec: t.codec ?? "",
        profile: t["codec-profile"] ?? null,
        channels: t["demux-channel-count"] ?? 0,
        layout: t["demux-channels"] ?? null,
        sampleRate: t["demux-samplerate"] ?? null,
        bitrate: null,
        language: t.lang ?? null,
        title: t.title ?? null,
        isDefault: t.default === true,
        atmos: /atmos/i.test(t["codec-profile"] ?? ""),
        webPlayable: true,
      };
      return { id: t.id, key: `a:${t.id}`, label: audioTrackLabel(a), lang: isCommentary(t.title) ? null : normLang(t.lang) };
    });
}

/** Subtitles drawn as pictures (Blu-ray, DVD, TV): their size and colours are the disc's. */
export const isPictureSub = (codec: string | undefined) => /pgs|vobsub|dvd|dvb|xsub/i.test(codec ?? "");

export function subtitleOptions(tracks: FilmTrack[]): (TrackOption & { id: number; forcedDefault: boolean })[] {
  return tracks
    .filter((t) => t.type === "sub" && !t.external)
    .map((t, order) => {
      const s: ProbeSubtitle = {
        index: t["ff-index"] ?? order,
        order,
        codec: t.codec ?? "",
        language: t.lang ?? null,
        title: t.title ?? null,
        isDefault: t.default === true,
        forced: t.forced === true,
        text: !isPictureSub(t.codec),
      };
      return { id: t.id, key: `t:${t.id}`, label: embeddedSubLabel(s), lang: normLang(t.lang), forcedDefault: s.forced && s.isDefault };
    });
}

const slashes = (p: string) => p.replace(/\//g, "\\").toLowerCase();

/** The track a subtitle choice stands for; null while its file has not been added yet. */
export function subtitleTrack(key: string, tracks: FilmTrack[]): number | null {
  if (key.startsWith("t:")) return Number(key.slice(2));
  const path = slashes(key.slice(2));
  return tracks.find((t) => t.type === "sub" && t.external && slashes(t["external-filename"] ?? "") === path)?.id ?? null;
}

/** mpv's `chapter-list` (starts only) as the player's chapters. */
export function chaptersOf(list: { time: number; title?: string }[], duration: number): ProbeChapter[] {
  return list.map((c, i) => ({ start: c.time, end: list[i + 1]?.time ?? (duration > 0 ? duration : c.time), title: c.title || null }));
}

/** One name per output, the default first: "Automatic", "Speakers (…)". WASAPI only, as mpv plays through it. */
export function deviceOptions(list: { name: string; description?: string }[]): { value: string; label: string }[] {
  const own = list.filter((d) => d.name.startsWith("wasapi/")).map((d) => ({ value: d.name, label: d.description || d.name }));
  return [{ value: "auto", label: "Windows' default" }, ...own];
}

/** A language's name for a note ("Dansk"), else the label. */
export const trackName = (o: TrackOption) => languageLabel(o.lang) ?? o.label;
