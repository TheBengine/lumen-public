// The subtitle language and size picked last, for the films opened after it.
const LANGUAGE = "lumen.subtitleLanguage";
const SIZE = "lumen.subtitleSize";

function read(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch (e) {
    console.error("reading a stored setting failed", key, e);
    return null;
  }
}
function write(key: string, value: string | null) {
  try {
    if (value === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, value);
  } catch (e) {
    console.error("storing a setting failed", key, e);
  }
}
export const storedSubtitleLanguage = () => read(LANGUAGE);
export const storeSubtitleLanguage = (lang: string | null) => write(LANGUAGE, lang);
export const storedSubtitleSize = () => read(SIZE);
export const storeSubtitleSize = (size: string) => write(SIZE, size);
