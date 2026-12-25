// The start screen's recent folders under React (in a minimal DOM, the backend mocked): the row
// menu, removing one by menu and by its button, and following a clear from Settings.
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, type MiniElement } from "../test/miniDom";
import { installMiniQuery } from "../test/miniQuery";
import type { ContinueItem, RecentFolder } from "../lib/shellApi";
import type { LaunchTarget } from "../lib/types";

const backend = {
  recentFoldersInfo: vi.fn<() => Promise<RecentFolder[]>>(),
  forgetRecent: vi.fn<(path: string) => Promise<null>>(),
  continueWatching: vi.fn<() => Promise<ContinueItem[]>>(),
  forgetPosition: vi.fn<(path: string) => Promise<null>>(),
};
vi.mock("../lib/shellApi", () => ({
  recentFoldersInfo: () => backend.recentFoldersInfo(),
  forgetRecent: (path: string) => backend.forgetRecent(path),
  continueWatching: () => backend.continueWatching(),
  forgetPosition: (path: string) => backend.forgetPosition(path),
  startPlaces: async () => [
    { label: "Pictures", path: "C:\\Users\\me\\Pictures", kind: "pictures" },
    { label: "OS (C:)", path: "C:\\", kind: "drive" },
  ],
  resolveDropped: async () => null,
}));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: async () => () => {} }) }));

const dom = installMiniDom();
installMiniQuery(dom.document);
// The menu places itself inside the window.
Object.assign(window, { innerWidth: 1280, innerHeight: 800 });
const { default: StartScreen } = await import("./StartScreen");
const { announcePlacesChange } = await import("../places/placesEvents");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});

const folder = (path: string, exists = true): RecentFolder => {
  const at = path.lastIndexOf("\\");
  return { path, name: path.slice(at + 1), parent: path.slice(0, at), exists };
};
const FERIE = folder("C:\\Photos\\Ferie");
const SCANS = folder("F:\\Old\\Scans", false);
const FILM = folder("G:\\Film");

const opened: string[] = [];
const launched: LaunchTarget[] = [];
const messages: { text: string; error: boolean }[] = [];

const all = (match: (el: MiniElement) => boolean) => findAll(dom.container, match);
const openButtons = () => all((el) => hasClass(el, "recent-open"));
const forgetButtons = () => all((el) => hasClass(el, "recent-forget"));
const names = () => all((el) => hasClass(el, "recent-name")).map((el) => el.textContent);
const menuLabels = () => all((el) => hasClass(el, "menu-label")).map((el) => el.textContent);
const menuItem = (label: string) => all((el) => el.getAttribute("role") === "menuitem").find((i) => i.textContent === label)!;
const openFolder = () => all((el) => hasClass(el, "start-open"))[0];
/** Lets promises that are already settled reach React. */
const settle = () => act(async () => {});
const mount = async () => {
  root = createRoot(dom.container as unknown as HTMLElement);
  await act(async () =>
    root!.render(
      <StartScreen
        onPick={() => {}}
        onOpen={(p) => void opened.push(p)}
        onLaunch={(t) => void launched.push(t)}
        onSettings={() => {}}
        onMessage={(text, error = false) => void messages.push({ text, error })}
      />,
    ),
  );
};
/** A key on the focused row button. */
const keyOn = (el: MiniElement, key: Record<string, unknown>) => {
  act(() => el.focus());
  act(() => void emit(el, "keydown", key));
};

beforeEach(() => {
  backend.recentFoldersInfo.mockResolvedValue([FERIE, SCANS, FILM]);
  backend.forgetRecent.mockResolvedValue(null);
  backend.continueWatching.mockResolvedValue([]);
  backend.forgetPosition.mockResolvedValue(null);
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  opened.length = 0;
  launched.length = 0;
  messages.length = 0;
  for (const f of Object.values(backend)) f.mockReset();
});

describe("start screen: continue watching", () => {
  const film = (name: string): ContinueItem => ({ path: `D:\\Film\\${name}.mkv`, name, folder: "D:\\Film", position: 1800, duration: 6120 });
  const cards = () => all((el) => hasClass(el, "continue-name")).map((el) => el.textContent);
  const remove = () => all((el) => hasClass(el, "continue-forget"));

  it("is not there without films left partway", async () => {
    await mount();
    expect(all((el) => el.localName === "h2").map((h) => h.textContent)).not.toContain("Continue watching");
  });

  it("shows what is left and opens the film", async () => {
    backend.continueWatching.mockResolvedValue([film("Druk")]);
    await mount();
    expect(all((el) => hasClass(el, "continue-left"))[0].textContent).toBe("1 h 12 min left");
    act(() => void emit(all((el) => hasClass(el, "continue-open"))[0], "click"));
    expect(launched).toEqual([{ type: "file", folder: "D:\\Film", file: "D:\\Film\\Druk.mkv" }]);
  });

  it("removes a film; the next one gets the focus", async () => {
    backend.continueWatching.mockResolvedValue([film("Druk"), film("Jagten")]);
    await mount();
    act(() => remove()[0].focus());
    backend.continueWatching.mockResolvedValue([film("Jagten")]);
    await act(async () => void emit(remove()[0], "click"));
    expect(backend.forgetPosition.mock.calls).toEqual([["D:\\Film\\Druk.mkv"]]);
    expect(cards()).toEqual(["Jagten"]);
    expect(dom.document.activeElement).toBe(remove()[0]);
  });
});

describe("start screen: places", () => {
  it("do not carry the sidebar's class names, whose rules would lay them out as a sidebar", async () => {
    await mount();
    const places = all((el) => el.localName === "button" && ["Pictures", "OS (C:)"].includes(el.textContent));
    expect(places.map((p) => p.className)).toEqual(["start-place", "start-place"]);
    expect((places[0].parentNode!.parentNode as MiniElement).className).toBe("start-places");
    expect(all((el) => hasClass(el, "place") || hasClass(el, "places"))).toEqual([]);
  });
});

describe("start screen: recent folders", () => {
  it("each row has a menu (Shift+F10, the Menu key, right-click) with Open and Remove from recent", async () => {
    await mount();
    expect(names()).toEqual(["Ferie", "Scans", "Film"]);

    keyOn(openButtons()[0], { key: "F10", shiftKey: true });
    expect(menuLabels()).toEqual(["Open", "Remove from recent"]);
    expect(all((el) => el.getAttribute("role") === "menu")[0].getAttribute("aria-label")).toBe("Ferie");
    act(() => void emit(menuItem("Open"), "click"));
    expect(opened).toEqual(["C:\\Photos\\Ferie"]);
    expect(menuLabels()).toEqual([]);

    keyOn(openButtons()[1], { key: "ContextMenu" });
    expect(all((el) => el.getAttribute("role") === "menu")[0].getAttribute("aria-label")).toBe("Scans");
    act(() => void emit(menuItem("Open"), "keydown", { key: "Escape" }));
    expect(menuLabels()).toEqual([]);
    expect(dom.document.activeElement).toBe(openButtons()[1]);

    // Right-click anywhere in the row, the remove button included.
    act(() => void emit(forgetButtons()[2], "contextmenu", { clientX: 40, clientY: 60 }));
    expect(all((el) => el.getAttribute("role") === "menu")[0].getAttribute("aria-label")).toBe("Film");
    expect(backend.forgetRecent).not.toHaveBeenCalled();
  });

  it("Remove from recent takes the row off at once; the next row gets the focus and the list is read again", async () => {
    let forgotten = () => {};
    backend.forgetRecent.mockReturnValue(new Promise((done) => (forgotten = () => done(null))));
    await mount();
    keyOn(openButtons()[1], { key: "F10", shiftKey: true });
    act(() => void emit(menuItem("Remove from recent"), "click"));
    // Before the backend has answered.
    expect(names()).toEqual(["Ferie", "Film"]);
    expect(backend.forgetRecent.mock.calls).toEqual([["F:\\Old\\Scans"]]);
    expect(dom.document.activeElement).toBe(openButtons()[1]);
    expect(backend.recentFoldersInfo).toHaveBeenCalledTimes(1);

    // An older folder takes the free place; the focus stays on the row it was given to.
    const film = openButtons()[1];
    backend.recentFoldersInfo.mockResolvedValue([FERIE, FILM, folder("I:\\Older")]);
    forgotten();
    await settle();
    expect(names()).toEqual(["Ferie", "Film", "Older"]);
    expect(dom.document.activeElement).toBe(film);
    expect(messages).toEqual([]);
  });

  it("the remove button passes the focus to the next row's button, and to Open folder after the last", async () => {
    await mount();
    act(() => forgetButtons()[2].focus());
    backend.recentFoldersInfo.mockResolvedValue([FERIE, SCANS]);
    await act(async () => void emit(forgetButtons()[2], "click"));
    expect(names()).toEqual(["Ferie", "Scans"]);
    // The last row went: the one above it now is the last.
    expect(dom.document.activeElement).toBe(forgetButtons()[1]);
    expect(forgetButtons()[1].getAttribute("aria-label")).toBe("Remove Scans from recent");

    backend.recentFoldersInfo.mockResolvedValue([FERIE]);
    await act(async () => void emit(forgetButtons()[1], "click"));
    backend.recentFoldersInfo.mockResolvedValue([]);
    await act(async () => void emit(forgetButtons()[0], "click"));
    expect(names()).toEqual([]);
    expect(dom.document.activeElement).toBe(openFolder());
    expect(backend.forgetRecent.mock.calls.map((c) => c[0])).toEqual(["G:\\Film", "F:\\Old\\Scans", "C:\\Photos\\Ferie"]);
  });

  it("a folder that could not be removed comes back, with a message", async () => {
    backend.forgetRecent.mockRejectedValue({ kind: "Io", message: "the database is locked" });
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await mount();
    await act(async () => void emit(forgetButtons()[0], "click"));
    expect(names()).toEqual(["Ferie", "Scans", "Film"]);
    expect(messages).toEqual([{ text: "Couldn't remove the folder from the list: the database is locked", error: true }]);
    expect(logged).toHaveBeenCalled();
    logged.mockRestore();
  });

  it("follows recent folders cleared in Settings", async () => {
    await mount();
    backend.recentFoldersInfo.mockResolvedValue([]);
    await act(async () => announcePlacesChange({ kind: "recent" }));
    expect(names()).toEqual([]);
    expect(all((el) => el.localName === "h2").map((h) => h.textContent)).not.toContain("Recent folders");
  });
});
