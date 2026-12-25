// The editable address bar's list logic (pure; tested).

/** A picked suggestion goes into the field with a trailing backslash, so the next level lists. */
export const acceptSuggestion = (path: string) => (path.endsWith("\\") ? path : `${path}\\`);

/** The highlighted suggestion after an arrow key: -1 is the typed text, the ends wrap through it. */
export function moveHighlight(at: number, by: 1 | -1, count: number): number {
  if (count === 0) return -1;
  const next = at + by;
  if (next >= count) return -1;
  if (next < -1) return count - 1;
  return next;
}

/** Whether a typed address should ask for completions: something typed that is not just quotes. */
export const wantsCompletion = (text: string) => text.trim().replace(/"/g, "") !== "";
