// The sidebar on its real data hook (in a minimal DOM, the backend mocked): removing a recent
// folder, and following pins and recent folders that were changed somewhere else.
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, installMiniDom } from "../test/miniDom";
import { installMiniQuery } from "../test/miniQuery";
import type { Place, Places } from "../lib/api";

const backend = {
  places: vi.fn<() => Promise<Places>>(),
  recentFolders: vi.fn<() => Promise<string[]>>(),
  unpinFolder: vi.fn<(path: string) => Promise<Place[]>>(),
  forgetRecent: vi.fn<(path: string) => Promise<null>>(),
};
vi.mock("../lib/api", () => ({
  places: () => backend.places(),
  recentFolders: () => backend.recentFolders(),
  driveLetters: async () => 4,
  pinFolder: async () => [],
  unpinFolder: (path: string) => backend.unpinFolder(path),
  movePin: async () => [],
}));
vi.mock("../lib/shellApi", () => ({ forgetRecent: (path: string) => backend.forgetRecent(path) }));

const dom = installMiniDom();
installMiniQuery(dom.document);
// The menu places itself inside the window; the drive watch is a timer this DOM does not have.
Object.assign(window, { innerWidth: 1280, innerHeight: 800, setInterval: () => 0, clearInterval: () => {} });
const { default: Sidebar } = await import("./Sidebar");
const { usePlaces } = await import("./usePlaces");
const { announcePlacesChange } = await import("./placesEvents");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});

const TRIP: Place = { path: "D:\\Photos\\Trip", label: "Trip" };
const WORK: Place = { path: "E:\\Work", label: "Work" };
const messages: { text: string; error: boolean }[] = [];

function Probe() {
  const p = usePlaces("C:\\Open", (text, error = false) => void messages.push({ text, error }));
  return (
    <Sidebar
      data={p.data}
      recent={p.recent}
      folder={"C:\\Open"}
      onNavigate={() => {}}
      onPin={p.pin}
      onUnpin={p.unpin}
      onMovePin={p.move}
      onForgetRecent={p.forgetRecent}
    />
  );
}

const rowTexts = () => findAll(dom.container, (el) => el.localName === "button" && el.className === "place").map((r) => r.textContent);
const row = (label: string) => findAll(dom.container, (el) => el.localName === "button" && el.className === "place").find((r) => r.textContent === label)!;
const menuItem = (label: string) => findAll(dom.container, (el) => el.getAttribute("role") === "menuitem").find((i) => i.textContent.startsWith(label))!;
/** Lets promises that are already settled reach React. */
const settle = () => act(async () => {});
const mount = async () => {
  root = createRoot(dom.container as unknown as HTMLElement);
  await act(async () => root!.render(<Probe />));
};
/** Shift+F10 on the row, then the menu item. */
const choose = (rowLabel: string, item: string) => {
  act(() => row(rowLabel).focus());
  act(() => void emit(row(rowLabel), "keydown", { key: "F10", shiftKey: true }));
  act(() => void emit(menuItem(item), "click"));
};

beforeEach(() => {
  backend.places.mockResolvedValue({ pinned: [TRIP, WORK], known: [], drives: [] });
  backend.recentFolders.mockResolvedValue(["F:\\Old\\Scans", "G:\\Film", "H:\\Live"]);
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  messages.length = 0;
  for (const f of Object.values(backend)) f.mockReset();
});

describe("the sidebar's recent folders", () => {
  it("a removed one leaves at once, is forgotten by the backend, and the list is read again", async () => {
    let forgotten = () => {};
    backend.forgetRecent.mockReturnValue(new Promise((done) => (forgotten = () => done(null))));
    await mount();
    expect(rowTexts()).toEqual(["Trip", "Work", "Scans", "Film", "Live"]);

    choose("Scans", "Remove from recent");
    // Before the backend has answered.
    expect(rowTexts()).toEqual(["Trip", "Work", "Film", "Live"]);
    expect(backend.forgetRecent.mock.calls).toEqual([["F:\\Old\\Scans"]]);
    expect(backend.recentFolders).toHaveBeenCalledTimes(1);

    // The backend's list has an older folder to fill the place.
    backend.recentFolders.mockResolvedValue(["G:\\Film", "H:\\Live", "I:\\Older"]);
    forgotten();
    await settle();
    expect(backend.recentFolders).toHaveBeenCalledTimes(2);
    expect(rowTexts()).toEqual(["Trip", "Work", "Film", "Live", "Older"]);
    expect(messages).toEqual([]);
  });

  it("comes back, with a message, when it could not be forgotten", async () => {
    backend.forgetRecent.mockRejectedValue({ kind: "Io", message: "the database is locked" });
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await mount();
    choose("Scans", "Remove from recent");
    expect(rowTexts()).not.toContain("Scans");
    await settle();
    expect(rowTexts()).toEqual(["Trip", "Work", "Scans", "Film", "Live"]);
    expect(messages).toEqual([{ text: "Couldn't remove the folder from the list: the database is locked", error: true }]);
    expect(logged).toHaveBeenCalled();
    logged.mockRestore();
  });

  it("are read again when they were cleared somewhere else (Settings)", async () => {
    await mount();
    backend.recentFolders.mockResolvedValue([]);
    await act(async () => announcePlacesChange({ kind: "recent" }));
    expect(rowTexts()).toEqual(["Trip", "Work"]);
  });
});

describe("the sidebar's pinned folders", () => {
  it("follow a pin removed somewhere else (Settings) at once, without asking the backend", async () => {
    await mount();
    backend.places.mockClear();
    act(() => announcePlacesChange({ kind: "pins", pinned: [TRIP] }));
    expect(rowTexts()).toEqual(["Trip", "Scans", "Film", "Live"]);
    expect(backend.places).not.toHaveBeenCalled();
  });

  it("unpinned from the row menu follow the backend's answer", async () => {
    backend.unpinFolder.mockResolvedValue([WORK]);
    await mount();
    choose("Trip", "Unpin");
    await settle();
    expect(backend.unpinFolder.mock.calls).toEqual([["D:\\Photos\\Trip"]]);
    expect(rowTexts()).toEqual(["Work", "Scans", "Film", "Live"]);
  });
});
