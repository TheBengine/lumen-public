// The equalizer: five bands and a few ready-made settings. The players do the filtering (mpv, or
// the webview's own audio nodes).

/** Must match `EQ_BANDS` in src-tauri/src/film/mod.rs. The first is a low shelf, the last a high one. */
export const EQ_BANDS = [
  { hz: 80, label: "Bass" },
  { hz: 250, label: "Low middle" },
  { hz: 1000, label: "Middle" },
  { hz: 4000, label: "High middle" },
  { hz: 10_000, label: "Treble" },
] as const;
export const EQ_MAX_DB = 12;

/** One gain per band, dB. */
export type Eq = readonly number[];
export const FLAT: Eq = [0, 0, 0, 0, 0];

export const EQ_PRESETS: { name: string; eq: Eq }[] = [
  { name: "Off", eq: FLAT },
  { name: "More bass", eq: [6, 3, 0, 0, 0] },
  { name: "Less bass", eq: [-6, -3, 0, 0, 0] },
  { name: "More treble", eq: [0, 0, 0, 3, 6] },
  { name: "Less treble", eq: [0, 0, 0, -3, -6] },
  { name: "Bass and treble", eq: [5, 2, -1, 2, 5] },
  { name: "Clear voices", eq: [-4, -2, 2, 4, 0] },
];

export const sameEq = (a: Eq, b: Eq) => a.length === b.length && a.every((v, i) => v === b[i]);
export const isFlat = (eq: Eq) => eq.every((v) => v === 0);
/** The ready-made setting `eq` is, or null for one of the viewer's own. */
export const presetOf = (eq: Eq) => EQ_PRESETS.find((p) => sameEq(p.eq, eq))?.name ?? null;

/** Stored or typed values made usable; flat for anything that isn't five numbers. */
export function usableEq(v: unknown): Eq {
  if (!Array.isArray(v) || v.length !== EQ_BANDS.length || !v.every((x) => typeof x === "number" && Number.isFinite(x))) return FLAT;
  return v.map((x: number) => Math.max(-EQ_MAX_DB, Math.min(EQ_MAX_DB, Math.round(x))));
}
