// The real places sidebar and address bar under React (in a minimal DOM).
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act, useState } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, installMiniDom, type MiniElement } from "../test/miniDom";
import { installMiniQuery } from "../test/miniQuery";
import type { Places } from "../lib/api";

const completions = vi.fn<(prefix: string) => Promise<string[]>>();
vi.mock("../lib/api", () => ({ completeFolder: (prefix: string) => completions(prefix) }));

const dom = installMiniDom();
installMiniQuery(dom.document);
// The menu places itself inside the window.
Object.assign(window, { innerWidth: 1280, innerHeight: 800 });
const { default: Sidebar } = await import("./Sidebar");
const { default: AddressBar } = await import("../topbar/AddressBar");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  completions.mockReset();
});

const data: Places = {
  pinned: [
    { path: "D:\\Photos\\Trip", label: "Trip" },
    { path: "E:\\Work", label: "Work" },
  ],
  known: [{ path: "C:\\Users\\me\\Pictures", label: "Pictures" }],
  drives: [{ path: "C:\\", label: "OS", kind: "fixed", freeBytes: 1e9, totalBytes: 2e9 }],
};

const rows = () => findAll(dom.container, (el) => el.localName === "button" && el.className === "place");
const rowNamed = (label: string) => rows().find((r) => r.textContent === label)!;
const render = (node: React.ReactNode) => {
  root ??= createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(node));
};

describe("places sidebar", () => {
  it("lists pinned, known folders, drives and recent folders; the open folder is current", () => {
    const go: string[] = [];
    render(
      <Sidebar
        data={data}
        recent={["E:\\Work", "F:\\Old\\Scans"]}
        folder={"d:\\photos\\trip\\"}
        onNavigate={(p) => go.push(p)}
        onPin={() => {}}
        onUnpin={() => {}}
        onMovePin={() => {}}
        onForgetRecent={() => {}}
      />,
    );
    // E:\Work is pinned, so Recent lists only the scans folder.
    expect(rows().map((r) => r.textContent)).toEqual(["Trip", "Work", "Pictures", "OS (C:)", "Scans"]);
    const trip = rowNamed("Trip");
    expect(trip.getAttribute("aria-current")).toBe("location");
    expect(trip.getAttribute("tabindex")).toBe("0");
    expect(rows().filter((r) => r.getAttribute("tabindex") === "0")).toHaveLength(1);
    // Every row takes dropped files.
    expect(rows().map((r) => r.getAttribute("data-drop-path"))).toEqual(["D:\\Photos\\Trip", "E:\\Work", "C:\\Users\\me\\Pictures", "C:\\", "F:\\Old\\Scans"]);
    act(() => void emit(trip, "click"));
    act(() => void emit(rowNamed("Pictures"), "click"));
    expect(go).toEqual(["C:\\Users\\me\\Pictures"]);
    expect(rowNamed("OS (C:)").getAttribute("title")).toContain("free of");
  });
});

describe("recent rows", () => {
  const forgotten: string[] = [];
  /** The sidebar with a parent that drops a forgotten folder at once, as usePlaces does. */
  function Recents({ start }: { start: string[] }) {
    const [recent, setRecent] = useState(start);
    return (
      <Sidebar
        data={data}
        recent={recent}
        folder={null}
        onNavigate={() => {}}
        onPin={() => {}}
        onUnpin={() => {}}
        onMovePin={() => {}}
        onForgetRecent={(path) => {
          forgotten.push(path);
          setRecent((r) => r.filter((p) => p !== path));
        }}
      />
    );
  }
  const menuItems = () => findAll(dom.container, (el) => el.getAttribute("role") === "menuitem");
  /** The items' labels, without the shortcut hints. */
  const labels = () => menuItems().map((i) => findAll(i, (el) => el.className === "menu-label")[0].textContent);
  const pick = (label: string) => act(() => void emit(menuItems()[labels().indexOf(label)], "click"));
  /** Shift+F10 or the Menu key on a focused row. */
  const openMenu = (row: MiniElement, key: Record<string, unknown> = { key: "F10", shiftKey: true }) => {
    act(() => row.focus());
    act(() => void emit(row, "keydown", key));
  };
  afterEach(() => void (forgotten.length = 0));

  it("offer Remove from recent in their menu (Shift+F10 or the Menu key); other rows do not", () => {
    render(<Recents start={["F:\\Old\\Scans", "G:\\Film"]} />);
    openMenu(rowNamed("Scans"));
    expect(labels()).toEqual(["Open", "Pin to sidebar", "Remove from recent"]);
    // The menu took the focus (its first item), so the keys work in it.
    expect(dom.document.activeElement).toBe(menuItems()[0]);
    act(() => void emit(menuItems()[0], "keydown", { key: "Escape" }));
    expect(menuItems()).toEqual([]);
    expect(dom.document.activeElement).toBe(rowNamed("Scans"));

    openMenu(rowNamed("Film"), { key: "ContextMenu" });
    expect(labels()).toContain("Remove from recent");
    act(() => void emit(menuItems()[0], "keydown", { key: "Escape" }));

    for (const other of ["Trip", "Pictures", "OS (C:)"]) {
      openMenu(rowNamed(other));
      expect(menuItems().length).toBeGreaterThan(0);
      expect(labels()).not.toContain("Remove from recent");
      act(() => void emit(menuItems()[0], "keydown", { key: "Escape" }));
    }
    expect(forgotten).toEqual([]);
  });

  it("leave at once when removed, and the row that takes the place gets the focus", () => {
    render(<Recents start={["F:\\Old\\Scans", "G:\\Film", "H:\\Music\\Live"]} />);
    openMenu(rowNamed("Film"));
    pick("Remove from recent");
    expect(forgotten).toEqual(["G:\\Film"]);
    expect(rows().map((r) => r.textContent)).toEqual(["Trip", "Work", "Pictures", "OS (C:)", "Scans", "Live"]);
    expect(menuItems()).toEqual([]);
    expect(dom.document.activeElement).toBe(rowNamed("Live"));

    // The last recent row: the one above it takes the focus.
    openMenu(rowNamed("Live"));
    pick("Remove from recent");
    expect(dom.document.activeElement).toBe(rowNamed("Scans"));

    // The only one left: Recent is gone, the last row of the column takes the focus.
    openMenu(rowNamed("Scans"));
    pick("Remove from recent");
    expect(forgotten).toEqual(["G:\\Film", "H:\\Music\\Live", "F:\\Old\\Scans"]);
    expect(rows().map((r) => r.textContent)).toEqual(["Trip", "Work", "Pictures", "OS (C:)"]);
    expect(dom.document.activeElement).toBe(rowNamed("OS (C:)"));
    expect(rows().filter((r) => r.getAttribute("tabindex") === "0")).toEqual([rowNamed("OS (C:)")]);
  });

  it("keep the focus where it is when the menu is used for something else", () => {
    render(<Recents start={["F:\\Old\\Scans", "G:\\Film"]} />);
    openMenu(rowNamed("Film"));
    pick("Pin to sidebar");
    expect(forgotten).toEqual([]);
    expect(dom.document.activeElement).toBe(rowNamed("Film"));
  });
});

describe("address bar", () => {
  const wait = (ms: number) => act(() => new Promise<void>((r) => setTimeout(r, ms)));
  const input = () => findAll(dom.container, (el) => el.localName === "input")[0];
  // Past react-dom's value tracker, as typing does.
  const type = (el: MiniElement, value: string) =>
    act(() => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")!.set!.call(el, value);
      emit(el, "input");
    });
  const key = (el: MiniElement, k: string) => act(() => void emit(el, "keydown", { key: k }));

  it("completes folder names with Tab and goes with Enter", async () => {
    completions.mockImplementation(async (prefix) => (prefix === "C:\\Us" ? ["C:\\Users", "C:\\UserData"] : []));
    const submitted: string[] = [];
    const closed: boolean[] = [];
    render(
      <AddressBar
        folder={"D:\\Photos"}
        onSubmit={async (t) => {
          submitted.push(t);
          return true;
        }}
        onClose={(byKey) => closed.push(byKey)}
      />,
    );
    expect(input().value).toBe("D:\\Photos");
    type(input(), "C:\\Us");
    await wait(100);
    expect(findAll(dom.container, (el) => el.getAttribute("role") === "option").map((o) => o.textContent)).toEqual(["C:\\Users", "C:\\UserData"]);
    key(input(), "ArrowDown");
    key(input(), "ArrowDown");
    expect(input().value).toBe("C:\\UserData");
    key(input(), "Tab");
    expect(input().value).toBe("C:\\UserData\\");
    key(input(), "Enter");
    await wait(0);
    expect(submitted).toEqual(["C:\\UserData\\"]);
    expect(closed).toEqual([true]);
  });

  it("stays open when nothing is at the address; Esc closes", async () => {
    completions.mockResolvedValue([]);
    const closed: boolean[] = [];
    render(<AddressBar folder={"D:\\Photos"} onSubmit={async () => false} onClose={(byKey) => closed.push(byKey)} />);
    type(input(), "Q:\\nowhere");
    key(input(), "Enter");
    await wait(0);
    expect(closed).toEqual([]);
    key(input(), "Escape");
    expect(closed).toEqual([true]);
  });
});
