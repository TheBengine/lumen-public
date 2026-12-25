import { useSyncExternalStore, type ReactNode } from "react";

/** The playhead's time in seconds, kept outside React state: while a video plays it changes with
 * every shown frame, and only what shows the time should draw again, not the whole editor. */
export interface Playhead {
  get(): number;
  set(t: number): void;
  subscribe(listener: () => void): () => void;
}

export function createPlayhead(): Playhead {
  let value = 0;
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set(t) {
      if (t === value) return;
      value = t;
      listeners.forEach((l) => l());
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

/** Draws `children` with the playhead's time, again whenever it changes. */
export function AtPlayhead({ playhead, children }: { playhead: Playhead; children: (time: number) => ReactNode }) {
  const time = useSyncExternalStore(playhead.subscribe, playhead.get);
  return <>{children(time)}</>;
}
