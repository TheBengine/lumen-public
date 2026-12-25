/**
 * File operations run one after another, in the order asked for, like Explorer's copy queue: a
 * drop, paste or delete while another batch runs waits for it instead of being dropped. Each job
 * is one Rust command (or a short chain of them); the queue only orders them.
 */
export interface FileQueue {
  /** Runs `job` after the jobs before it; resolves or rejects with its result. */
  run<T>(job: () => Promise<T>): Promise<T>;
  /** Jobs waiting behind the running one. */
  waiting(): number;
  /** Called whenever `waiting()` changes. */
  subscribe(f: () => void): () => void;
}

export function createFileQueue(): FileQueue {
  let tail: Promise<unknown> = Promise.resolve();
  let queued = 0; // running + waiting
  const subs = new Set<() => void>();
  const notify = () => {
    for (const f of subs) f();
  };
  return {
    run<T>(job: () => Promise<T>): Promise<T> {
      queued++;
      notify();
      const next = tail.then(job).finally(() => {
        queued--;
        notify();
      });
      // A failed job must not stop the ones behind it; its caller gets the error from `next`.
      tail = next.catch(() => undefined);
      return next;
    },
    waiting: () => Math.max(0, queued - 1),
    subscribe(f) {
      subs.add(f);
      return () => subs.delete(f);
    },
  };
}
