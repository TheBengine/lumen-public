// The sound language picked last, for the films opened after it.
const KEY = "lumen.soundLanguage";

export function storedSoundLanguage(): string | null {
  try {
    return window.localStorage.getItem(KEY);
  } catch (e) {
    console.error("reading the sound language failed", e);
    return null;
  }
}

export function storeSoundLanguage(lang: string) {
  try {
    window.localStorage.setItem(KEY, lang);
  } catch (e) {
    console.error("storing the sound language failed", e);
  }
}
