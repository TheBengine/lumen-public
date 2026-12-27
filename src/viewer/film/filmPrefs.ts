// The film player's choices that outlast a film: which engine plays, and how sound and screen are used.
const KEY = "lumen.film";

export interface FilmPrefs {
  /** False: films play in the webview, as before the film engine. */
  engine: boolean;
  /** mpv's name of the output device; "auto" follows Windows. */
  device: string;
  /** Dolby and DTS go to the receiver undecoded (Atmos and DTS:X included). */
  passthrough: boolean;
  /** Lumen alone uses the device: no mixing or resampling by Windows. */
  exclusive: boolean;
  /** In fullscreen the screen switches to a refresh rate that suits the film. */
  matchRate: boolean;
  /** Offer the film engine in the simpler player. */
  offer: boolean;
}
export const DEFAULT_FILM_PREFS: FilmPrefs = { engine: true, device: "auto", passthrough: false, exclusive: false, matchRate: false, offer: true };

/** What was stored, with the default for everything missing or of the wrong type. */
export function parseFilmPrefs(text: string | null): FilmPrefs {
  if (!text) return DEFAULT_FILM_PREFS;
  const raw = JSON.parse(text) as Record<string, unknown> | null;
  const out: Record<string, unknown> = { ...DEFAULT_FILM_PREFS };
  for (const [k, v] of Object.entries(DEFAULT_FILM_PREFS)) if (typeof raw?.[k] === typeof v) out[k] = raw?.[k];
  return out as unknown as FilmPrefs;
}

export function filmPrefs(): FilmPrefs {
  try {
    return parseFilmPrefs(window.localStorage.getItem(KEY));
  } catch (e) {
    console.error("reading the film settings failed", e);
    return DEFAULT_FILM_PREFS;
  }
}

export function storeFilmPrefs(change: Partial<FilmPrefs>): FilmPrefs {
  const next = { ...filmPrefs(), ...change };
  try {
    window.localStorage.setItem(KEY, JSON.stringify(next));
  } catch (e) {
    console.error("storing the film settings failed", e);
  }
  return next;
}
