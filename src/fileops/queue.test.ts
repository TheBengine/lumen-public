import { describe, expect, it } from "vitest";
import { createFileQueue } from "./queue";

const later = () => {
  let resolve!: () => void;
  const p = new Promise<void>((r) => (resolve = r));
  return { p, resolve };
};

describe("file queue", () => {
  it("runs jobs one at a time in order and counts the waiting ones", async () => {
    const q = createFileQueue();
    const order: string[] = [];
    const first = later();
    const counts: number[] = [];
    q.subscribe(() => counts.push(q.waiting()));
    const a = q.run(async () => {
      order.push("a start");
      await first.p;
      order.push("a end");
      return 1;
    });
    const b = q.run(async () => {
      order.push("b");
      return 2;
    });
    expect(q.waiting()).toBe(1);
    await Promise.resolve();
    expect(order).toEqual(["a start"]);
    first.resolve();
    expect(await a).toBe(1);
    expect(await b).toBe(2);
    expect(order).toEqual(["a start", "a end", "b"]);
    expect(q.waiting()).toBe(0);
    expect(counts).toEqual([0, 1, 0, 0]);
  });

  it("a failed job reaches its caller and does not stop the next", async () => {
    const q = createFileQueue();
    const bad = q.run(async () => {
      throw new Error("disk full");
    });
    const good = q.run(async () => "ok");
    await expect(bad).rejects.toThrow("disk full");
    expect(await good).toBe("ok");
  });
});
