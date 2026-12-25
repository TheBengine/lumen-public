// Saving tags (in a minimal DOM): the player showing the sound lets go of the file before the write
// and takes it up with the file's new version once the write answered, also when it fails.
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, installMiniDom, MiniElement } from "../test/miniDom";
import type { Entry, TagPatch } from "../lib/types";

const log: string[] = [];
let answer: () => Promise<unknown> = () => Promise.resolve([]);
vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("../lib/api", () => ({
  writeAudioTags: (paths: string[], patch: TagPatch) => {
    log.push(`write ${paths.join()} ${JSON.stringify(patch)}`);
    return answer();
  },
  prepareAudio: () => Promise.resolve(null),
  cancelAudio: () => Promise.resolve(null),
}));

const dom = installMiniDom();
// react-dom listens to `input` events only where the document says it has them (it checks once, as it loads).
Object.assign(globalThis.document, { oninput: null });
const { default: TagEditor } = await import("./TagEditor");
const { registerSoundHolder } = await import("../viewer/player/soundHold");

const entry: Entry = { path: "C:\\m\\song.mp3", name: "song.mp3", kind: "audio", ext: "mp3", size: 1, modifiedMs: 100, sortKey: "song.mp3" };

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
let unregister: (() => void) | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  unregister?.();
  log.length = 0;
});

const settle = () =>
  act(async () => {
    for (let i = 0; i < 4; i++) await Promise.resolve();
  });
const button = (text: string) => {
  const found = findAll(dom.container, (el) => el.localName === "button" && el.textContent.trim() === text)[0];
  if (!found) throw new Error(`no ${text} button`);
  return found;
};
/** Types into a controlled input the way a browser does (past React's value tracker). */
const type = (label: string, text: string) => {
  const input = findAll(dom.container, (el) => el.localName === "input" && el.getAttribute("aria-label") === label)[0];
  // React treats only inputs of a text type as typed into.
  Object.assign(input, { type: "text" });
  Object.getOwnPropertyDescriptor(MiniElement.prototype, "value")!.set!.call(input, text);
  act(() => void emit(input, "input"));
};

async function saveTitle(title: string) {
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<TagEditor entry={entry} tags={null} onSaved={() => void log.push("saved")} />));
  act(() => void emit(button("Edit tags"), "click"));
  type("Title", title);
  const form = findAll(dom.container, (el) => el.localName === "form")[0];
  act(() => void emit(form, "submit"));
  await settle();
}

it("lets the player go before writing and takes it up with the new version", async () => {
  unregister = registerSoundHolder(entry.path, () => {
    log.push("hold");
    return (v) => void log.push(`take up ${v}`);
  });
  answer = () => Promise.resolve([{ path: entry.path, error: null, undo: { title: "" }, modifiedMs: 250 }]);
  await saveTitle("New");
  expect(log).toEqual(["hold", `write ${entry.path} {"title":"New"}`, "take up 250", "saved"]);
});

it("takes the player up again when the write fails", async () => {
  unregister = registerSoundHolder(entry.path, () => {
    log.push("hold");
    return (v) => void log.push(`take up ${v}`);
  });
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  answer = () => Promise.reject(new Error("locked"));
  await saveTitle("New");
  expect(log).toEqual(["hold", `write ${entry.path} {"title":"New"}`, "take up undefined"]);
  error.mockRestore();
});

it("a file the write left as it was is taken up without a version", async () => {
  unregister = registerSoundHolder(entry.path, () => {
    log.push("hold");
    return (v) => void log.push(`take up ${v}`);
  });
  answer = () => Promise.resolve([{ path: entry.path, error: "read-only", undo: null, modifiedMs: null }]);
  await saveTitle("New");
  expect(log).toEqual(["hold", `write ${entry.path} {"title":"New"}`, "take up undefined"]);
});
