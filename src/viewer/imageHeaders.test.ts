import { describe, expect, it } from "vitest";
import { boundedMemo } from "./imageHeaders";

describe("boundedMemo", () => {
  it("loads each key once and drops the oldest beyond the bound", async () => {
    const calls: string[] = [];
    const get = boundedMemo(async (k) => {
      calls.push(k);
      return k.length;
    }, 2);
    expect(await get("a")).toBe(1);
    expect(await get("a")).toBe(1);
    await get("bb");
    await get("a"); // a is now the newest
    await get("ccc"); // drops bb
    await get("a");
    await get("bb");
    expect(calls).toEqual(["a", "bb", "ccc", "bb"]);
  });
  it("forgets failures so a later call tries again", async () => {
    let n = 0;
    const get = boundedMemo(async () => {
      n += 1;
      if (n === 1) throw new Error("busy");
      return n;
    }, 4);
    await expect(get("x")).rejects.toThrow("busy");
    await Promise.resolve();
    expect(await get("x")).toBe(2);
  });
});
