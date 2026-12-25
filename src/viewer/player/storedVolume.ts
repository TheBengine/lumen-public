// The volume last used (a per-computer convenience; 1 when unknown or storage is unavailable).
const VOLUME_KEY = "lumen.volume";

export function storedVolume(): number {
  try {
    const v = Number(window.localStorage.getItem(VOLUME_KEY) ?? "1");
    return Number.isFinite(v) ? Math.max(0, Math.min(1, v)) : 1;
  } catch (e) {
    console.error("reading the stored volume failed", e);
    return 1;
  }
}

export function storeVolume(v: number) {
  try {
    window.localStorage.setItem(VOLUME_KEY, String(v));
  } catch (e) {
    console.error("storing the volume failed", e);
  }
}
