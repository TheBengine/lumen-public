// What is saved before the window closes. A closing window destroys the page without unmounting
// React, so whatever waits on a timer (a pane's view, an editor's last edit) registers here and is
// stored first.

const flushers = new Set<() => Promise<void>>();

/** `flush` runs before the window closes; the returned function takes it off the list again. */
export function onWindowClosing(flush: () => Promise<void>): () => void {
  flushers.add(flush);
  return () => {
    flushers.delete(flush);
  };
}

/** Runs everything registered now (the window is closing). One that fails does not stop the others. */
export const flushBeforeClosing = (): Promise<void> =>
  Promise.all([...flushers].map((f) => f().catch((e: unknown) => console.error("lumen: a save before closing failed", e)))).then(() => undefined);
