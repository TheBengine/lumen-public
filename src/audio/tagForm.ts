// The tag form of the sound info panel: what each field shows and the patch a save sends.
import type { AudioTags, TagPatch } from "../lib/types";

export type TagField = keyof TagPatch;

export const TAG_FIELDS: { key: TagField; label: string; number?: boolean; wide?: boolean }[] = [
  { key: "title", label: "Title", wide: true },
  { key: "artist", label: "Artist", wide: true },
  { key: "albumArtist", label: "Album artist", wide: true },
  { key: "album", label: "Album", wide: true },
  { key: "track", label: "Track", number: true },
  { key: "trackTotal", label: "of", number: true },
  { key: "disc", label: "Disc", number: true },
  { key: "discTotal", label: "of", number: true },
  { key: "year", label: "Year", number: true },
  { key: "genre", label: "Genre", wide: true },
  { key: "composer", label: "Composer", wide: true },
  { key: "comment", label: "Comment", wide: true },
];

export type TagDraft = Record<TagField, string>;

/** The form's text for each field. */
export function draftOf(t: AudioTags | null | undefined): TagDraft {
  const out = {} as TagDraft;
  for (const f of TAG_FIELDS) {
    const v = t ? (t as unknown as Record<string, string | number | null>)[f.key] : null;
    out[f.key] = v === null || v === undefined ? "" : String(v);
  }
  return out;
}

/** A field's problem ("Track must be a whole number"), or null. */
export function fieldProblem(key: TagField, text: string): string | null {
  const f = TAG_FIELDS.find((x) => x.key === key);
  if (!f?.number || text.trim() === "") return null;
  const n = Number(text.trim());
  if (!Number.isInteger(n) || n < 0) return `${f.label === "of" ? "The total" : f.label} must be a whole number`;
  if (key === "year" && (n < 1 || n > 9999)) return "The year must be between 1 and 9999";
  if (n > 9999) return "That number is too large";
  return null;
}

/** Only what changed from `before` ("" removes a field). */
export function patchOf(before: TagDraft, now: TagDraft): TagPatch {
  const p: TagPatch = {};
  for (const f of TAG_FIELDS) {
    const a = before[f.key].trim();
    const b = now[f.key].trim();
    if (a === b) continue;
    if (f.number) (p as Record<string, number>)[f.key] = b === "" ? 0 : Number(b);
    else (p as Record<string, string>)[f.key] = b;
  }
  return p;
}

export const isEmptyPatch = (p: TagPatch) => Object.keys(p).length === 0;
