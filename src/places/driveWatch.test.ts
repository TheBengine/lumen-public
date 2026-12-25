import { describe, expect, it, vi } from "vitest";

vi.mock("../lib/api", () => ({ driveLetters: () => Promise.resolve(0) }));

const { createDriveWatch, driveBit, driveChanged, DRIVE_WATCH_MS } = await import("./driveWatch");

const C = 1 << 2;
const Q = 1 << 16;

function watch() {
  let letters = C;
  let focused = true;
  let run: (() => void) | null = null;
  const stopped = { count: 0 };
  const heard: [number, number][] = [];
  const w = createDriveWatch({
    ask: () => Promise.resolve(letters),
    focused: () => focused,
    every: (r, ms) => {
      expect(ms).toBe(DRIVE_WATCH_MS);
      run = r;
      return () => {
        run = null;
        stopped.count++;
      };
    },
    log: () => {},
  });
  const tick = async () => {
    run?.();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  };
  return {
    w,
    heard,
    stopped,
    tick,
    set: (l: number) => (letters = l),
    focus: (f: boolean) => (focused = f),
    running: () => run !== null,
    listen: () => w.subscribe((now, before) => heard.push([now, before])),
  };
}

describe("drive letters", () => {
  it("has a bit per drive letter and none for a network path", () => {
    expect(driveBit("C:\\Photos")).toBe(C);
    expect(driveBit("q:\\")).toBe(Q);
    expect(driveBit("\\\\nas\\film")).toBe(0);
    expect(driveChanged("Q:\\Fav", C, C | Q)).toBe(true);
    expect(driveChanged("Q:\\Fav", C | Q, C)).toBe(true);
    expect(driveChanged("C:\\Photos", C, C | Q)).toBe(false);
    expect(driveChanged("\\\\nas\\film", C, C | Q)).toBe(false);
  });
});

describe("the drive watch", () => {
  it("says nothing about the drives that were there when it started", async () => {
    const t = watch();
    t.listen();
    await t.tick();
    await t.tick();
    expect(t.heard).toEqual([]);
  });

  it("tells every listener when a drive comes or goes", async () => {
    const t = watch();
    t.listen();
    const other: number[] = [];
    t.w.subscribe((now) => other.push(now));
    await t.tick();
    t.set(C | Q);
    await t.tick();
    t.set(C);
    await t.tick();
    expect(t.heard).toEqual([
      [C | Q, C],
      [C, C | Q],
    ]);
    expect(other).toEqual([C | Q, C]);
  });

  it("hears a drive pulled while another window was in front, once Lumen is back", async () => {
    const t = watch();
    t.set(C | Q);
    t.listen();
    await t.tick();
    t.focus(false);
    t.set(C);
    await t.tick();
    expect(t.heard).toEqual([]);
    t.focus(true);
    await t.tick();
    expect(t.heard).toEqual([[C, C | Q]]);
  });

  it("stops asking when nobody listens", async () => {
    const t = watch();
    const end = t.listen();
    expect(t.running()).toBe(true);
    end();
    expect(t.running()).toBe(false);
    expect(t.stopped.count).toBe(1);
  });
});
