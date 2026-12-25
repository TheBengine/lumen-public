// Chapters of a video: which one is playing and where Page Up / Page Down go.
import type { ProbeChapter } from "../../lib/api";

/** Page Up within this many seconds of a chapter's start goes to the chapter before it. */
const RESTART_S = 3;

/** Index of the chapter playing at `t`; -1 before the first. */
export function chapterIndexAt(chapters: ProbeChapter[], t: number): number {
  let found = -1;
  for (let i = 0; i < chapters.length; i++) {
    if (chapters[i].start <= t + 0.001) found = i;
    else break;
  }
  return found;
}

/** Start of the next chapter after `t`; null in the last one. */
export function nextChapterStart(chapters: ProbeChapter[], t: number): number | null {
  const next = chapters.find((c) => c.start > t + 0.5);
  return next ? next.start : null;
}

/**
 * Page Up: the start of the playing chapter, or of the one before when it only just began; null
 * at the very start of the first.
 */
export function prevChapterStart(chapters: ProbeChapter[], t: number): number | null {
  const i = chapterIndexAt(chapters, t);
  if (i < 0) return null;
  if (t - chapters[i].start > RESTART_S) return chapters[i].start;
  return i > 0 ? chapters[i - 1].start : null;
}

/** "Chapter 3 · The Heist"; a title that only says "Chapter 3" is not repeated. */
export function chapterLabel(chapters: ProbeChapter[], i: number): string {
  const title = chapters[i]?.title?.trim();
  const base = `Chapter ${i + 1}`;
  if (!title || /^(chapter|kapitel|chapitre)\s*0*\d+$/i.test(title) || /^\d+$/.test(title)) return base;
  return `${base} · ${title}`;
}
