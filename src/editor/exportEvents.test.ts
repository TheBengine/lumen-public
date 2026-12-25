import { describe, expect, test } from "vitest";
import { createJobRouter, type JobEvent } from "./exportEvents";

const progress = (job: number, path: string): JobEvent => ({
  type: "progress",
  e: { job, path, done: 1, total: 1, outcome: { output: `${path}.out`, lossless: false, reencoded: false, replaced: false } },
});
const finished = (job: number): JobEvent => ({ type: "finished", e: { job, cancelled: false } });

describe("createJobRouter", () => {
  test("buffers events that arrive before the job id, then delivers only that job's, in order", () => {
    const got: JobEvent[] = [];
    const r = createJobRouter((ev) => got.push(ev));
    r.push(progress(7, "a"));
    r.push(progress(8, "x"));
    r.push(finished(7));
    expect(got).toEqual([]);
    r.setJob(7);
    expect(got).toEqual([progress(7, "a"), finished(7)]);
    r.push(progress(8, "y"));
    r.push(progress(7, "late"));
    expect(got).toEqual([progress(7, "a"), finished(7), progress(7, "late")]);
  });
});
