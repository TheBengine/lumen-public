// Settings > Places under React (in a minimal DOM, the backend mocked): the pinned folders that
// are away with Unpin, and clearing the recent folders; both by keyboard, inside the real dialog.
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, type MiniElement } from "../test/miniDom";
import { installMiniQuery } from "../test/miniQuery";
import type { Place } from "../lib/api";
import type { NoteInput } from "../app/notifications";
import type { PinStatus } from "./placesApi";
import type { PlacesChange } from "./placesEvents";

const backend = {
  pinnedStatus: vi.fn<() => Promise<PinStatus[]>>(),
  clearRecentFolders: vi.fn<() => Promise<number>>(),
  unpinFolder: vi.fn<(path: string) => Promise<Place[]>>(),
};
vi.mock("./placesApi", () => ({
  pinnedStatus: () => backend.pinnedStatus(),
  clearRecentFolders: () => backend.clearRecentFolders(),
}));
vi.mock("../lib/api", () => ({
  unpinFolder: (path: string) => backend.unpinFolder(path),
  getEditSettings: async () => ({ replaceOriginal: false, outputSubfolder: "Edited" }),
  getViewerPrefs: async () => ({ nextAfterRating: false }),
}));
vi.mock("../lib/shellApi", () => ({ getShellSettings: async () => ({ startup: "lastFolder" }) }));

const dom = installMiniDom();
installMiniQuery(dom.document);
const { default: PlacesSettings } = await import("./PlacesSettings");
const { default: SettingsDialog } = await import("../app/SettingsDialog");
const { onPlacesChange } = await import("./placesEvents");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});

const TRIP: PinStatus = { path: "D:\\Photos\\Trip", label: "Trip", available: true };
const FILM: PinStatus = { path: "X:\\Film", label: "Film", available: false };
const NAS: PinStatus = { path: "\\\\nas\\photos\\2019", label: "2019", available: false };

const notes: NoteInput[] = [];
const notify = (n: NoteInput) => notes.push(n);
const changes: PlacesChange[] = [];
let stopListening = () => {};

const all = (match: (el: MiniElement) => boolean) => findAll(dom.container, match);
const buttons = () => all((el) => el.localName === "button");
const button = (text: string) => buttons().find((b) => b.textContent === text)!;
const unpinButtons = () => buttons().filter((b) => b.textContent === "Unpin");
const pinRows = () => all((el) => hasClass(el, "settings-pin")).map((li) => all((el) => li.contains(el) && el.localName === "span" && !hasClass(el, "settings-pin-text")).map((s) => s.textContent));
const text = () => dom.container.textContent;
const click = (el: MiniElement) => act(() => void emit(el, "click"));
/** Lets promises that are already settled reach React. */
const settle = () => act(async () => {});
const mount = async (node: React.ReactNode) => {
  root = createRoot(dom.container as unknown as HTMLElement);
  await act(async () => root!.render(node));
};

beforeEach(() => {
  stopListening = onPlacesChange((c) => changes.push(c));
  backend.pinnedStatus.mockResolvedValue([FILM, TRIP, NAS]);
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  stopListening();
  notes.length = 0;
  changes.length = 0;
  for (const f of Object.values(backend)) f.mockReset();
});

describe("Settings > Places: pinned folders that are not available", () => {
  it("lists only the pins that are away, each with its full path and an Unpin button", async () => {
    await mount(<PlacesSettings notify={notify} />);
    expect(backend.pinnedStatus).toHaveBeenCalledTimes(1);
    expect(pinRows()).toEqual([
      ["Film", "X:\\Film"],
      ["2019", "\\\\nas\\photos\\2019"],
    ]);
    // Two folders may share a name: the button says which one it unpins.
    expect(unpinButtons().map((b) => b.getAttribute("aria-label"))).toEqual(["Unpin Film, X:\\Film", "Unpin 2019, \\\\nas\\photos\\2019"]);
    expect(text()).not.toContain("D:\\Photos\\Trip");
  });

  it("says so when every pinned folder is available, or none is pinned", async () => {
    backend.pinnedStatus.mockResolvedValue([TRIP]);
    await mount(<PlacesSettings notify={notify} />);
    expect(text()).toContain("Every pinned folder is available.");
    expect(unpinButtons()).toEqual([]);
    act(() => root?.unmount());

    backend.pinnedStatus.mockResolvedValue([]);
    await mount(<PlacesSettings notify={notify} />);
    expect(text()).toContain("No folders are pinned.");
  });

  it("Unpin removes the row at once, tells every list of pins, and the next Unpin takes the focus", async () => {
    let answered = (_: Place[]) => {};
    backend.unpinFolder.mockReturnValue(new Promise((done) => (answered = done)));
    await mount(<PlacesSettings notify={notify} />);
    act(() => unpinButtons()[0].focus());
    click(unpinButtons()[0]);
    // Before the backend has answered.
    expect(pinRows()).toEqual([["2019", "\\\\nas\\photos\\2019"]]);
    expect(backend.unpinFolder.mock.calls).toEqual([["X:\\Film"]]);
    expect(dom.document.activeElement).toBe(unpinButtons()[0]);
    expect(changes).toEqual([]);

    // The backend answers with the pins the sidebar lists now.
    await act(async () => answered([{ path: TRIP.path, label: TRIP.label }]));
    expect(changes).toEqual([{ kind: "pins", pinned: [{ path: "D:\\Photos\\Trip", label: "Trip" }] }]);
    expect(notes).toEqual([{ text: "Unpinned Film." }]);
    // The list is not asked for again.
    expect(backend.pinnedStatus).toHaveBeenCalledTimes(1);
  });

  it("after the last one, the line that says so has the focus (never Clear recent folders)", async () => {
    backend.pinnedStatus.mockResolvedValue([FILM, TRIP]);
    backend.unpinFolder.mockResolvedValue([{ path: TRIP.path, label: TRIP.label }]);
    await mount(<PlacesSettings notify={notify} />);
    act(() => unpinButtons()[0].focus());
    click(unpinButtons()[0]);
    const none = all((el) => el.localName === "p" && el.textContent === "Every pinned folder is available.")[0];
    expect(dom.document.activeElement).toBe(none);
    // A Tab stop only while it has the focus: Tab moves on from it, and it is not one afterwards.
    expect(none.getAttribute("tabindex")).toBe("0");
    act(() => button("Clear recent folders…").focus());
    expect(none.getAttribute("tabindex")).toBe("-1");
    await settle();
  });

  it("a pin that could not be removed comes back, with a message", async () => {
    backend.unpinFolder.mockRejectedValue({ kind: "Io", message: "the database is locked" });
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await mount(<PlacesSettings notify={notify} />);
    click(unpinButtons()[0]);
    expect(pinRows()).toHaveLength(1);
    await settle();
    expect(pinRows()).toHaveLength(2);
    expect(notes).toEqual([{ text: "Couldn't unpin Film: the database is locked", kind: "error" }]);
    expect(changes).toEqual([]);
    expect(logged).toHaveBeenCalled();
    logged.mockRestore();
  });

  it("says when the pins could not be read, instead of claiming there are none", async () => {
    backend.pinnedStatus.mockRejectedValue({ kind: "Io", message: "the database is locked" });
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await mount(<PlacesSettings notify={notify} />);
    expect(all((el) => el.getAttribute("role") === "alert").map((el) => el.textContent)).toEqual(["Couldn't list the pinned folders: the database is locked"]);
    expect(text()).not.toContain("No folders are pinned.");
    logged.mockRestore();
  });
});

describe("Settings > Places: recent folders", () => {
  it("Clear asks first, with the focus on Cancel; Cancel changes nothing and gives the focus back", async () => {
    await mount(<PlacesSettings notify={notify} />);
    click(button("Clear recent folders…"));
    expect(text()).toContain("Clear every recent folder?");
    expect(dom.document.activeElement).toBe(button("Cancel"));
    click(button("Cancel"));
    expect(text()).not.toContain("Clear every recent folder?");
    expect(dom.document.activeElement).toBe(button("Clear recent folders…"));
    expect(backend.clearRecentFolders).not.toHaveBeenCalled();
    expect(changes).toEqual([]);
  });

  it("Clear empties them, tells every list of recent folders and says how many there were", async () => {
    backend.clearRecentFolders.mockResolvedValue(12);
    await mount(<PlacesSettings notify={notify} />);
    click(button("Clear recent folders…"));
    click(button("Clear"));
    expect(backend.clearRecentFolders).toHaveBeenCalledTimes(1);
    expect(dom.document.activeElement).toBe(button("Clear recent folders…"));
    await settle();
    expect(changes).toEqual([{ kind: "recent" }]);
    expect(notes).toEqual([{ text: "Cleared 12 recent folders." }]);
  });

  it("says so when clearing failed, and tells no list", async () => {
    backend.clearRecentFolders.mockRejectedValue({ kind: "Io", message: "the database is locked" });
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await mount(<PlacesSettings notify={notify} />);
    click(button("Clear recent folders…"));
    click(button("Clear"));
    await settle();
    expect(notes).toEqual([{ text: "Couldn't clear the recent folders: the database is locked", kind: "error" }]);
    expect(changes).toEqual([]);
    logged.mockRestore();
  });
});

describe("the Settings dialog", () => {
  const dialog = (onClose: () => void) => (
    <SettingsDialog
      showHidden={false}
      onToggleHidden={() => {}}
      privateWindow={false}
      onTogglePrivate={() => {}}
      photoMap={false}
      onPhotoMap={() => {}}
      onSetDefault={() => {}}
      onShowLog={() => {}}
      notify={notify}
      onClose={onClose}
    />
  );

  it("has a Places section; Esc in the question takes the question back, the next Esc closes Settings", async () => {
    let closed = 0;
    await mount(dialog(() => closed++));
    expect(backend.pinnedStatus).not.toHaveBeenCalled();
    await act(async () => void emit(button("Places"), "click"));
    expect(button("Places").getAttribute("aria-current")).toBe("page");
    expect(pinRows().map((r) => r[1])).toEqual(["X:\\Film", "\\\\nas\\photos\\2019"]);

    click(button("Clear recent folders…"));
    act(() => void emit(button("Cancel"), "keydown", { key: "Escape" }));
    expect(text()).not.toContain("Clear every recent folder?");
    expect(closed).toBe(0);
    expect(dom.document.activeElement).toBe(button("Clear recent folders…"));

    act(() => void emit(button("Clear recent folders…"), "keydown", { key: "Escape" }));
    expect(closed).toBe(1);
  });

  it("after the last unavailable pin is removed the keys still work: Tab goes on to the next control, Esc closes", async () => {
    backend.pinnedStatus.mockResolvedValue([FILM]);
    backend.unpinFolder.mockResolvedValue([]);
    let closed = 0;
    await mount(dialog(() => closed++));
    await act(async () => void emit(button("Places"), "click"));
    act(() => unpinButtons()[0].focus());
    await act(async () => void emit(unpinButtons()[0], "click"));
    const at = dom.document.activeElement!;
    expect(at.textContent).toBe("No folders are pinned.");
    // Still inside the dialog, so its keys work.
    expect(all((el) => el.getAttribute("role") === "dialog")[0].contains(at)).toBe(true);
    act(() => void emit(at, "keydown", { key: "Tab" }));
    expect(dom.document.activeElement).toBe(button("Clear recent folders…"));
    act(() => void emit(button("Clear recent folders…"), "keydown", { key: "Tab", shiftKey: true }));
    // Back over the line (no longer a Tab stop) to the section list.
    expect(dom.document.activeElement).toBe(button("About"));
    act(() => void emit(button("About"), "keydown", { key: "Escape" }));
    expect(closed).toBe(1);
  });
});
