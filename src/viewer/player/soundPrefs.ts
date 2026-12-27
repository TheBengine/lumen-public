// The sound choices that outlast Lumen: the equalizer, and music played equally loud.
import { FLAT, usableEq, type Eq } from "./equalizer";

const KEY = "lumen.sound";

export interface SoundPrefs {
  eq: Eq;
  /** Sound files are played equally loud. */
  even: boolean;
}
export const DEFAULT_SOUND_PREFS: SoundPrefs = { eq: FLAT, even: true };

export function parseSoundPrefs(text: string | null): SoundPrefs {
  if (!text) return DEFAULT_SOUND_PREFS;
  const raw = JSON.parse(text) as { eq?: unknown; even?: unknown } | null;
  return { eq: usableEq(raw?.eq), even: typeof raw?.even === "boolean" ? raw.even : DEFAULT_SOUND_PREFS.even };
}

export function soundPrefs(): SoundPrefs {
  try {
    return parseSoundPrefs(window.localStorage.getItem(KEY));
  } catch (e) {
    console.error("reading the sound settings failed", e);
    return DEFAULT_SOUND_PREFS;
  }
}

export function storeSoundPrefs(change: Partial<SoundPrefs>): SoundPrefs {
  const next = { ...soundPrefs(), ...change };
  try {
    window.localStorage.setItem(KEY, JSON.stringify(next));
  } catch (e) {
    console.error("storing the sound settings failed", e);
  }
  return next;
}
