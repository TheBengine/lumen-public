import type { FileJob } from "./api";

/** A byte count as people read it: "850 KB", "85 MB", "1.2 GB". */
export function bytesShort(n: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let v = n;
  let u = 0;
  while (v >= 1000 && u < units.length - 1) {
    v /= 1000;
    u++;
  }
  if (u === 0) return `${Math.round(v)} ${units[0]}`;
  return `${v >= 10 ? Math.round(v) : v.toFixed(1)} ${units[u]}`;
}

/** "a few seconds left", "40 s left", "2 min left", "1 h 5 min left". */
export function timeLeft(sec: number): string {
  if (sec < 5) return "a few seconds left";
  if (sec < 60) return `${Math.round(sec / 5) * 5} s left`;
  const min = Math.round(sec / 60);
  if (min < 60) return `${min} min left`;
  return `${Math.floor(min / 60)} h ${min % 60} min left`;
}

/**
 * The strip's line for a job: "Copying 12 of 340 to Ferie · 85 MB/s · 2 min left". The label's
 * first word is the verb ("Copying to Ferie" → "Copying 12 of 340 to Ferie").
 */
export function jobLine(job: FileJob): string {
  const space = job.label.indexOf(" ");
  const verb = space < 0 ? job.label : job.label.slice(0, space);
  const rest = space < 0 ? "" : job.label.slice(space);
  const count =
    job.itemsTotal > 1 ? ` ${Math.min(job.itemsDone + 1, job.itemsTotal)} of ${job.itemsTotal}` : job.current ? ` ${job.current}` : "";
  const parts = [`${verb}${count}${rest}`];
  if (job.bytesTotal > 0 && job.bytesPerSec > 0) parts.push(`${bytesShort(job.bytesPerSec)}/s`);
  if (job.etaSec !== null && job.etaSec >= 3) parts.push(timeLeft(job.etaSec));
  return parts.join(" · ");
}

/** 0–1: bytes when there are bytes to copy, else items. */
export function jobFraction(job: FileJob): number {
  if (job.bytesTotal > 0) return Math.min(1, job.bytesDone / job.bytesTotal);
  if (job.itemsTotal > 0) return Math.min(1, job.itemsDone / job.itemsTotal);
  return 0;
}

/** The Cancel button's name: "Cancel copying". */
export function cancelLabel(job: FileJob): string {
  const space = job.label.indexOf(" ");
  return `Cancel ${(space < 0 ? job.label : job.label.slice(0, space)).toLowerCase()}`;
}
