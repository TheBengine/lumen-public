// The real tab strip under React (in a minimal DOM).
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, installMiniDom, type MiniElement } from "../test/miniDom";
import { initialTabs, patchTab, type Tabs } from "./tabsModel";

const dom = installMiniDom();
const { default: TabStrip } = await import("./TabStrip");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

const saved = (left: string | null) => ({ left, right: null, split: false, rightActive: false, ratio: 0.5 });
const model = (): Tabs => initialTabs({ tabs: [saved("C:\\Photos\\Ferie"), saved(null), saved("D:\\")], active: 0 });

function mount(tabs: Tabs, hidden = false) {
  const on = { activate: vi.fn(), close: vi.fn(), create: vi.fn(), move: vi.fn(), duplicate: vi.fn(), closeOthers: vi.fn(), reopen: vi.fn() };
  const render = (t: Tabs) =>
    act(() =>
      root!.render(<TabStrip tabs={t.tabs} active={t.active} hidden={hidden} onActivate={on.activate} onClose={on.close} onNew={on.create} onDuplicate={on.duplicate} onCloseOthers={on.closeOthers} onReopen={on.reopen} onMove={on.move} />),
    );
  root = createRoot(dom.container as unknown as HTMLElement);
  render(tabs);
  return { on, render };
}
const byRole = (role: string) => findAll(dom.container, (el) => el.getAttribute("role") === role);
const tab = (label: string) => byRole("tab").find((t) => t.textContent === label)!;
const wrap = (label: string) => tab(label).parentNode as MiniElement;
const closeOf = (label: string) => findAll(wrap(label), (el) => el.className === "tab-close")[0];

describe("tab strip", () => {
  it("is a tablist: one tab per folder, the active one selected and the only Tab stop", () => {
    mount(model());
    expect(byRole("tablist")).toHaveLength(1);
    expect(byRole("tab").map((t) => t.textContent)).toEqual(["Ferie", "Start", "D:"]);
    expect(byRole("tab").map((t) => t.getAttribute("aria-selected"))).toEqual(["true", "false", "false"]);
    expect(byRole("tab").map((t) => t.getAttribute("tabindex"))).toEqual(["0", "-1", "-1"]);
    // The tooltip is the whole path.
    expect(wrap("Ferie").getAttribute("title")).toBe("C:\\Photos\\Ferie");
    expect(wrap("Start").getAttribute("title")).toBe("Start screen");
    expect(closeOf("Ferie").getAttribute("aria-label")).toBe("Close Ferie");
  });

  it("a tab on a folder takes dropped files, the start screen does not", () => {
    mount(model());
    expect(wrap("Ferie").getAttribute("data-drop-path")).toBe("C:\\Photos\\Ferie");
    expect(wrap("Ferie").hasAttribute("data-drop-always")).toBe(true);
    expect(wrap("Start").hasAttribute("data-drop-path")).toBe(false);
    expect(wrap("D:").getAttribute("data-tab-id")).toBe("3");
  });

  it("a press shows a tab, the + opens one, the cross and a middle-click close one", () => {
    const { on } = mount(model());
    act(() => void emit(tab("D:"), "pointerdown", { button: 0 }));
    expect(on.activate).toHaveBeenLastCalledWith(3);
    act(() => void emit(findAll(dom.container, (el) => el.className === "tab-new")[0], "click"));
    expect(on.create).toHaveBeenCalledTimes(1);
    // The cross closes its own tab without showing it first.
    on.activate.mockClear();
    act(() => void emit(closeOf("Start"), "pointerdown", { button: 0 }));
    act(() => void emit(closeOf("Start"), "click"));
    expect(on.close).toHaveBeenLastCalledWith(2);
    expect(on.activate).not.toHaveBeenCalled();
    act(() => void emit(tab("D:"), "auxclick", { button: 1 }));
    expect(on.close).toHaveBeenLastCalledWith(3);
    // A right-button press does nothing here.
    act(() => void emit(tab("Ferie"), "pointerdown", { button: 2 }));
    expect(on.activate).not.toHaveBeenCalled();
  });

  it("arrow keys move between the tabs and keep the focus in the strip", () => {
    const { on, render } = mount(model());
    act(() => tab("Ferie").focus());
    act(() => void emit(tab("Ferie"), "keydown", { key: "ArrowRight" }));
    expect(on.activate).toHaveBeenLastCalledWith(2);
    expect(dom.document.activeElement).toBe(tab("Start"));
    act(() => void emit(tab("Start"), "keydown", { key: "End" }));
    expect(on.activate).toHaveBeenLastCalledWith(3);
    act(() => void emit(tab("D:"), "keydown", { key: "ArrowRight" }));
    expect(on.activate).toHaveBeenLastCalledWith(1);
    act(() => void emit(tab("Ferie"), "keydown", { key: "Delete" }));
    expect(on.close).toHaveBeenLastCalledWith(1);
    // With Ctrl the key is not the strip's (Ctrl+Tab is the window's).
    on.activate.mockClear();
    act(() => void emit(tab("Ferie"), "keydown", { key: "ArrowRight", ctrlKey: true }));
    expect(on.activate).not.toHaveBeenCalled();
    // A tab shown from elsewhere while the focus is in the strip takes the focus along.
    act(() => tab("Ferie").focus());
    render({ ...model(), active: 3 });
    expect(dom.document.activeElement).toBe(tab("D:"));
  });

  it("names follow the folder, a search and the active pane", () => {
    const { render } = mount(model());
    render(patchTab(model(), 1, { left: "E:\\Work", search: null }));
    expect(byRole("tab")[0].textContent).toBe("Work");
    render(patchTab(model(), 1, { search: "beach" }));
    expect(byRole("tab")[0].textContent).toBe("Search: beach");
  });

  it("is not there under the viewer and the editors", () => {
    mount(model(), true);
    const strip = findAll(dom.container, (el) => el.className === "tabstrip")[0];
    expect(strip.hasAttribute("hidden")).toBe(true);
  });
});
