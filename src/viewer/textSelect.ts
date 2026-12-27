// Pure helpers of the text layer (W on a photo): the words Rust found in the picture, which one is
// under the pointer, and what a selection copies. Boxes are in shares (0 to 1) of the picture as
// shown, upright; `angle` turns them onto the picture about its centre.
import { rotatedSize } from "./zoom";
import type { Size, Zoom } from "./zoom";

export interface TextWord {
  text: string;
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface PictureText {
  /** Degrees clockwise. */
  angle: number;
  /** The boxes belong to the picture turned this many quarter turns clockwise (it lay on its side). */
  turned: number;
  lines: TextWord[][];
}
/** First and last word of a selection as made (either way round), as indexes into all the words. */
export interface WordRange {
  from: number;
  to: number;
}
export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface Point {
  x: number;
  y: number;
}

/** The words' own picture: its size, and the degrees it is turned to lie on the shown one. */
export const textSheet = (text: PictureText, nat: Size): { size: Size; angle: number } => ({
  size: rotatedSize(nat, text.turned),
  angle: text.angle - text.turned * 90,
});

/** A point of the view (CSS px from its top-left) in the words' upright space, in image pixels. */
export function toTextPoint(p: Point, view: Size, nat: Size, z: Zoom, angle: number): Point {
  const x = (p.x - view.w / 2 - z.x) / z.scale;
  const y = (p.y - view.h / 2 - z.y) / z.scale;
  const a = (-angle * Math.PI) / 180;
  return { x: x * Math.cos(a) - y * Math.sin(a) + nat.w / 2, y: x * Math.sin(a) + y * Math.cos(a) + nat.h / 2 };
}

/** The box around a line's words `first` to `last`, in shares of the picture. */
export function lineBox(line: TextWord[], first = 0, last = line.length - 1): Box {
  const words = line.slice(first, last + 1);
  const x = Math.min(...words.map((w) => w.x));
  const y = Math.min(...words.map((w) => w.y));
  return { x, y, w: Math.max(...words.map((w) => w.x + w.w)) - x, h: Math.max(...words.map((w) => w.y + w.h)) - y };
}

/** How far `v` lies outside a..a+len. */
const outside = (v: number, a: number, len: number) => Math.max(a - v, 0, v - a - len);

/**
 * The word nearest to `p` (image pixels), as an index into all the words; -1 without words. Height
 * counts more, so a drag past the end of a line stays on that line.
 */
export function nearestWord(text: PictureText, p: Point, nat: Size): number {
  let best = -1;
  let bestDistance = Infinity;
  let i = 0;
  for (const line of text.lines) {
    const row = lineBox(line);
    const dy = outside(p.y, row.y * nat.h, row.h * nat.h) * 4;
    for (const w of line) {
      const d = Math.hypot(outside(p.x, w.x * nat.w, w.w * nat.w), dy);
      if (d < bestDistance) {
        best = i;
        bestDistance = d;
      }
      i++;
    }
  }
  return best;
}

/** The whole line the word `index` is in. */
export function lineRange(text: PictureText, index: number): WordRange {
  let start = 0;
  for (const line of text.lines) {
    if (index < start + line.length) return { from: start, to: start + line.length - 1 };
    start += line.length;
  }
  return { from: index, to: index };
}

export const wordCount = (text: PictureText): number => text.lines.reduce((n, l) => n + l.length, 0);

/** Each line's selected words as (line, first, last); lines without any are left out. */
function selectedLines(text: PictureText, range: WordRange): { line: TextWord[]; first: number; last: number }[] {
  const [a, b] = [Math.min(range.from, range.to), Math.max(range.from, range.to)];
  let start = 0;
  return text.lines.flatMap((line) => {
    const first = Math.max(a - start, 0);
    const last = Math.min(b - start, line.length - 1);
    start += line.length;
    return first <= last ? [{ line, first, last }] : [];
  });
}

/** One band per line of the selection. */
export const selectionBoxes = (text: PictureText, range: WordRange): Box[] =>
  selectedLines(text, range).map(({ line, first, last }) => lineBox(line, first, last));

/** The selected words, lines kept apart; the whole text without a selection. */
export function copiedText(text: PictureText, range: WordRange | null): string {
  return selectedLines(text, range ?? { from: 0, to: wordCount(text) - 1 })
    .map(({ line, first, last }) => line.slice(first, last + 1).map((w) => w.text).join(" "))
    .join("\n");
}
