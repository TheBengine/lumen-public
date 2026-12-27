import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { emit, findAll, installMiniDom, type MiniElement } from "../test/miniDom";
import type { AddonStatus } from "./addonApi";

const dom = installMiniDom();

const back = vi.hoisted(() => ({ status: null as unknown, calls: [] as string[], finish: null as null | ((ok: boolean) => void), progress: null as null | ((e: { payload: unknown }) => void) }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string) => {
    back.calls.push(cmd);
    if (cmd === "addon_status") return Promise.resolve(back.status);
    if (cmd === "addon_install") return new Promise((r) => (back.finish = r));
    return Promise.resolve(null);
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (_: string, cb: (e: { payload: unknown }) => void) => {
    back.progress = cb;
    return Promise.resolve(() => {});
  },
}));
import AddonControl from "./AddonControl";

const MB = 1_000_000;
const state = (s: Partial<AddonStatus>) => (back.status = { installed: false, downloading: false, done: 0, total: 30 * MB, ...s });
let host: MiniElement;
let root: Root;
let createRoot: typeof import("react-dom/client").createRoot;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(() => {
  back.calls.length = 0;
  host = dom.document.createElement("div");
  root = createRoot(host as unknown as Element);
});
afterEach(() => act(() => root.unmount()));
const show = () => act(async () => root.render(<AddonControl id="x" name="X">settings</AddonControl>));
const press = (text: string) => act(async () => void emit(findAll(host, (el) => el.tagName === "BUTTON" && el.textContent.startsWith(text))[0], "click"));

it("downloads on request, shows how far it is, and offers its settings and Remove afterwards", async () => {
  state({});
  await show();
  expect(host.textContent).toBe("Download (30.0 MB)");
  await press("Download");
  await act(async () => back.progress!({ payload: { id: "x", done: 12 * MB, total: 30 * MB } }));
  expect(host.textContent).toBe("12.0 MB of 30.0 MBStop");
  state({ installed: true });
  await act(async () => back.finish!(true));
  expect(host.textContent).toBe("settingsRemove");
});

it("goes on with a stopped download, or throws it away", async () => {
  state({ done: 10 * MB });
  await show();
  expect(host.textContent).toBe("Go on downloading (20.0 MB left)Discard");
  state({});
  await press("Discard");
  expect(back.calls).toContain("addon_remove");
  expect(host.textContent).toBe("Download (30.0 MB)");
});
