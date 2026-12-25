import type { ExportFinished, ExportProgress } from "../lib/types";

export type JobEvent = { type: "progress"; e: ExportProgress } | { type: "finished"; e: ExportFinished };

/**
 * Export events can arrive before `exportEdits` resolves with the job id: subscribe first, push
 * every event here, and call `setJob` once the id is known. Events are delivered in order and
 * only for that job.
 */
export function createJobRouter(onEvent: (ev: JobEvent) => void) {
  let job: number | null = null;
  const buffer: JobEvent[] = [];
  return {
    push(ev: JobEvent) {
      if (job === null) buffer.push(ev);
      else if (ev.e.job === job) onEvent(ev);
    },
    setJob(id: number) {
      job = id;
      for (const ev of buffer.splice(0)) if (ev.e.job === id) onEvent(ev);
    },
  };
}
