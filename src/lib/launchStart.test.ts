import { expect, it, vi } from "vitest";
import { noteLaunch, onStart, takeStart } from "./launchStart";

const file = (name: string, startMs?: number) => ({ type: "file", folder: "C:\\v", file: `C:\\v\\${name}`, startMs }) as const;

it("gives the time once, to the right file", () => {
  noteLaunch(file("a.mp4", 83250));
  expect(takeStart("C:\\v\\b.mp4")).toBeNull();
  expect(takeStart("c:\\V\\a.mp4")).toBe(83.25);
  expect(takeStart("C:\\v\\a.mp4")).toBeNull();
});

it("a launch without a time forgets the time before it", () => {
  noteLaunch(file("a.mp4", 0));
  noteLaunch(file("a.mp4"));
  expect(takeStart("C:\\v\\a.mp4")).toBeNull();
});

it("tells an open player", () => {
  const cb = vi.fn();
  const stop = onStart(cb);
  noteLaunch(file("a.mp4", 5000));
  stop();
  noteLaunch(file("a.mp4", 6000));
  expect(cb).toHaveBeenCalledTimes(1);
});
