// Which sound tracks the player offers and which one it starts with (used by `useSoundTracks`).
import type { ProbeAudio } from "../../lib/api";
import { audioTrackLabel, codecLabel, defaultAudio, languageLabel, nativeTrackIndex, normLang, soundName } from "./labels";

/** A track as the element's `audioTracks` lists it. */
export interface AudioTrackLike {
  id: string;
  label: string;
  language: string;
  enabled: boolean;
}

export interface SoundOption {
  key: string;
  label: string;
  /** Absolute stream index (probed tracks only). */
  stream: number | null;
  /** Index into the element's `audioTracks`. */
  native: number | null;
  /** The element plays it itself; otherwise FFmpeg decodes it into a separate file. */
  playable: boolean;
  /** "Dolby Digital Plus 5.1". */
  name: string;
  /** "Dolby Digital Plus". */
  codec: string;
  /** Its language, to start the next film in; null when not known or for a commentary. */
  lang: string | null;
}

/** A track's menu text from the element itself: its title, else its language; handler names don't count. */
export function nativeName(t: AudioTrackLike, i: number): string {
  const title = t.label && !/handler/i.test(t.label) ? t.label : null;
  return title ?? languageLabel(t.language) ?? `Track ${i + 1}`;
}

const isCommentary = (title: string | null) => /comment|kommentar/i.test(title ?? "");

/**
 * The tracks in the menu. With the file's probe: every probed track (the ones the webview plays are
 * switched on the element, the others prepared by FFmpeg). Lumen's converted copy holds every track
 * in the file's order, all playable, so they map one to one once the element lists them all.
 * Without a usable probe: what the element itself lists.
 */
export function soundOptions(probed: ProbeAudio[], native: AudioTrackLike[], converted: boolean): SoundOption[] {
  if (probed.length > 0 && (!converted || native.length === probed.length)) {
    return probed.map((a) => ({
      key: `s:${a.index}`,
      label: audioTrackLabel(a),
      stream: a.index,
      native: converted ? a.order : nativeTrackIndex(probed, a.order, native.length),
      playable: converted || a.webPlayable,
      name: soundName(a),
      codec: codecLabel(a.codec, a.profile),
      lang: isCommentary(a.title) ? null : normLang(a.language),
    }));
  }
  return native.map((t, i) => ({ key: `n:${i}`, label: nativeName(t, i), stream: null, native: i, playable: true, name: nativeName(t, i), codec: "", lang: isCommentary(t.label) ? null : normLang(t.language) }));
}

/**
 * The track the file starts with, once it can be told: one in the language chosen last (`lang`; the
 * default track when that speaks it, never a commentary), else its default track. Prepared by FFmpeg when
 * the webview can't play it, switched on when the element has another one on. `wait`: the element
 * has not listed its tracks yet. `choose: null`: nothing to do.
 */
export function startingSound(audio: ProbeAudio[], native: AudioTrackLike[], lang: string | null = null): { wait: true } | { wait: false; choose: string | null } {
  const spoken = lang === null ? [] : audio.filter((a) => normLang(a.language) === lang && !isCommentary(a.title));
  const d = defaultAudio(spoken) ?? defaultAudio(audio);
  if (!d) return { wait: false, choose: null };
  if (!d.webPlayable) return { wait: false, choose: `s:${d.index}` };
  if (native.length === 0) return { wait: true };
  const i = nativeTrackIndex(audio, d.order, native.length);
  return { wait: false, choose: i !== null && !native[i]?.enabled ? `s:${d.index}` : null };
}

/**
 * Whether the sound heard now keeps playing while another track is prepared: yes when the viewer
 * switches away from a track the element plays (it is heard until the new one is ready); no for the
 * starting track (the element may be playing some other track of the file meanwhile).
 */
export const keepsSoundWhilePreparing = (current: SoundOption | undefined, starting: boolean) => !starting && current?.playable === true;
