import { beforeEach, describe, expect, it } from "vitest";
import { cutStore, followCutFiles } from "./cutStore";

beforeEach(() => cutStore.set([]));

describe("cut store", () => {
  it("knows a cut path whatever its case or slashes", () => {
    cutStore.set(["D:\\Pics\\A.JPG", "D:\\Pics\\Trip"]);
    expect(cutStore.has("d:\\pics\\a.jpg")).toBe(true);
    expect(cutStore.has("D:/Pics/Trip/")).toBe(true);
    expect(cutStore.has("D:\\Pics\\b.jpg")).toBe(false);
  });

  it("tells only the tiles whose state changed", () => {
    const calls: string[] = [];
    const offA = cutStore.subscribe(() => calls.push("a"), "D:\\p\\a.jpg");
    cutStore.subscribe(() => calls.push("b"), "D:\\p\\b.jpg");
    cutStore.subscribe(() => calls.push("c"), "D:\\p\\c.jpg");
    cutStore.set(["D:\\p\\a.jpg", "D:\\p\\b.jpg"]);
    expect(calls).toEqual(["a", "b"]);
    calls.length = 0;
    // b stays cut, a is no longer, c is new.
    cutStore.set(["D:\\P\\B.jpg", "D:\\p\\c.jpg"]);
    expect(calls.sort()).toEqual(["a", "c"]);
    calls.length = 0;
    offA();
    cutStore.set([]);
    expect(calls.sort()).toEqual(["b", "c"]);
    expect(cutStore.has("D:\\p\\b.jpg")).toBe(false);
  });

  it("stays quick with a folder of 2,000 cut files", () => {
    const paths = Array.from({ length: 2000 }, (_, i) => `D:\\big\\img${i}.jpg`);
    let told = 0;
    cutStore.subscribe(() => told++, paths[1234]);
    cutStore.set(paths);
    expect(told).toBe(1);
    expect(cutStore.has(paths[1999])).toBe(true);
    cutStore.set(paths); // the same list again: nobody is told
    expect(told).toBe(1);
  });
});

describe("following the clipboard", () => {
  const api = () => {
    let emit: (paths: string[]) => void = () => {};
    let answer: (paths: string[]) => void = () => {};
    let fail: (e: unknown) => void = () => {};
    let stopped = 0;
    return {
      onCutFiles: (cb: (paths: string[]) => void) => {
        emit = cb;
        return Promise.resolve(() => void stopped++);
      },
      cutFiles: () =>
        new Promise<string[]>((res, rej) => {
          answer = res;
          fail = rej;
        }),
      emit: (p: string[]) => emit(p),
      answer: (p: string[]) => answer(p),
      fail: (e: unknown) => fail(e),
      stopped: () => stopped,
    };
  };
  const settle = () => new Promise((r) => setTimeout(r, 0));

  it("shows what was cut before Lumen asked, then follows changes", async () => {
    const a = api();
    const stop = followCutFiles(a, () => {});
    await settle();
    a.answer(["D:\\p\\a.jpg"]);
    await settle();
    expect(cutStore.has("D:\\p\\a.jpg")).toBe(true);
    a.emit(["D:\\p\\b.jpg"]);
    expect(cutStore.has("D:\\p\\a.jpg")).toBe(false);
    expect(cutStore.has("D:\\p\\b.jpg")).toBe(true);
    a.emit([]);
    expect(cutStore.has("D:\\p\\b.jpg")).toBe(false);
    stop();
    await settle();
    expect(a.stopped()).toBe(1);
  });

  it("keeps a change that arrived before the first answer", async () => {
    const a = api();
    followCutFiles(a, () => {});
    await settle();
    a.emit(["D:\\p\\new.jpg"]);
    a.answer(["D:\\p\\old.jpg"]);
    await settle();
    expect(cutStore.has("D:\\p\\new.jpg")).toBe(true);
    expect(cutStore.has("D:\\p\\old.jpg")).toBe(false);
  });

  it("reports a failed first read and still follows changes", async () => {
    const a = api();
    const errors: unknown[] = [];
    followCutFiles(a, (_what, e) => errors.push(e));
    await settle();
    a.fail("boom");
    await settle();
    expect(errors).toEqual(["boom"]);
    a.emit(["D:\\p\\a.jpg"]);
    expect(cutStore.has("D:\\p\\a.jpg")).toBe(true);
  });

  it("ignores an answer that comes after it was stopped", async () => {
    const a = api();
    const stop = followCutFiles(a, () => {});
    stop();
    await settle();
    a.answer(["D:\\p\\a.jpg"]);
    await settle();
    expect(cutStore.has("D:\\p\\a.jpg")).toBe(false);
    expect(a.stopped()).toBe(1);
  });
});
