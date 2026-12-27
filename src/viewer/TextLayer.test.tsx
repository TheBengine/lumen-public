// The text layer in a minimal DOM: Ctrl+A / Ctrl+C / Esc belong to it while it is open, and a
// picture without text (or one that can't be read) says so and ends it.
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../test/miniDom";
import type { PictureText } from "./textSelect";

let answer: () => Promise<PictureText>;
const asked: unknown[][] = [];
vi.mock("../lib/api", () => ({
  imageText: (...args: unknown[]) => {
    asked.push(args);
    return answer();
  },
}));
const dom = installMiniDom();
const { default: TextLayer } = await import("./TextLayer");

const copied: string[] = [];
vi.stubGlobal("navigator", { userAgent: "", clipboard: { writeText: (t: string) => (copied.push(t), Promise.resolve()) } });
const w = (text: string, x: number) => ({ text, x, y: 0.1, w: 0.1, h: 0.1 });
const said: string[] = [];
let ended = 0;
let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  copied.length = said.length = asked.length = ended = 0;
});

async function open(result: () => Promise<PictureText>) {
  answer = result;
  root = createRoot(dom.container as unknown as HTMLElement);
  await act(async () => {
    root!.render(
      <TextLayer path="a.png" page={0} frame={null} quarter={1} view={{ w: 800, h: 600 }} nat={{ w: 400, h: 300 }} z={{ scale: 1, x: 0, y: 0 }}
        onEnd={() => ended++} onMessage={(t) => said.push(t)} />,
    );
    for (let i = 0; i < 5; i++) await Promise.resolve();
  });
}
const press = (key: string, ctrlKey = false) =>
  act(async () => {
    dom.pressKey(key, { ctrl: ctrlKey });
    for (let i = 0; i < 5; i++) await Promise.resolve();
  });

it("copies the text and closes with Esc", async () => {
  await open(() => Promise.resolve({ angle: 0, turned: 0, lines: [[w("Hej", 0.1), w("Lumen", 0.3)]] }));
  expect(asked).toEqual([["a.png", 0, 1, null]]);
  await press("c", true);
  await press("a", true);
  await press("c", true);
  expect(copied).toEqual(["Hej Lumen", "Hej Lumen"]);
  expect(said).toEqual(["Copied all the text", "Copied the selected text"]);
  expect(ended).toBe(0);
  await press("Escape");
  expect(ended).toBe(1);
});

it("says when there is no text or it can't be read", async () => {
  await open(() => Promise.resolve({ angle: 0, turned: 0, lines: [] }));
  expect([said, ended]).toEqual([["No text found in this picture"], 1]);
  act(() => root?.unmount());
  vi.spyOn(console, "error").mockImplementation(() => {});
  await open(() => Promise.reject({ kind: "Unsupported", message: "no language" }));
  expect([said[1], ended]).toEqual(["Couldn't read the text: no language", 2]);
});
