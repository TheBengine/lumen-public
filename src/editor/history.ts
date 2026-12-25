export interface History<T> {
  current(): T;
  push(v: T): void;
  undo(): T | null;
  redo(): T | null;
  canUndo(): boolean;
  canRedo(): boolean;
}

export function createHistory<T>(initial: T, limit = 100): History<T> {
  if (!(limit >= 1)) throw new RangeError(`history limit must be >= 1, got ${limit}`);
  const items: T[] = [initial];
  let i = 0;
  return {
    current: () => items[i],
    push(v) {
      items.length = i + 1;
      items.push(v);
      // `limit` undo steps means limit + 1 entries (the current one plus its history).
      if (items.length > limit + 1) items.splice(0, items.length - (limit + 1));
      i = items.length - 1;
    },
    undo() {
      if (i === 0) return null;
      return items[--i];
    },
    redo() {
      if (i >= items.length - 1) return null;
      return items[++i];
    },
    canUndo: () => i > 0,
    canRedo: () => i < items.length - 1,
  };
}
