// Back and forward through folders (pure; tested). Both lists are stacks with the newest last.

export interface NavHistory {
  back: string[];
  forward: string[];
}

export type NavStep =
  /** A new place: the one left goes on Back, Forward is cleared. */
  | { type: "push" }
  /** `steps` places back (1 is the Back button; more from the Back menu). */
  | { type: "back"; steps: number }
  | { type: "forward" }
  /** The same place again, or a start-up open: the lists stay. */
  | { type: "stay" };

/**
 * The lists after a navigation. `leaving` is the folder that was open (null when there was none or
 * it is not a place to come back to, such as a search view). Jumping back several places puts the
 * skipped ones on Forward in order, so Forward walks back through them as in Explorer.
 */
export function historyAfter(h: NavHistory, step: NavStep, leaving: string | null): NavHistory {
  const left = leaving === null ? [] : [leaving];
  switch (step.type) {
    case "push":
      return { back: [...h.back, ...left], forward: [] };
    case "back": {
      const n = Math.max(1, Math.min(step.steps, h.back.length));
      if (h.back.length === 0) return h;
      const skipped = h.back.slice(h.back.length - n + 1).reverse();
      return { back: h.back.slice(0, h.back.length - n), forward: [...h.forward, ...left, ...skipped] };
    }
    case "forward":
      if (h.forward.length === 0) return h;
      return { back: [...h.back, ...left], forward: h.forward.slice(0, -1) };
    case "stay":
      return h;
  }
}

/** The Back menu: the folders behind, newest first, each with how many steps back it is. */
export function backMenu(back: string[], limit = 15): { path: string; steps: number }[] {
  const out: { path: string; steps: number }[] = [];
  for (let i = back.length - 1; i >= 0 && out.length < limit; i--) out.push({ path: back[i], steps: back.length - i });
  return out;
}
