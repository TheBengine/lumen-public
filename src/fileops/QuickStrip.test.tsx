// The quick strip under the real React reconciler (in a minimal DOM): slots are drop targets,
// a click opens the folder, and folding is remembered.
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom } from "../test/miniDom";

const dom = installMiniDom();
const { default: QuickStrip } = await import("./QuickStrip");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  dom.storage.clear();
});

const slots = (...set: [number, string][]) => {
  const s: (string | null)[] = Array(9).fill(null);
  for (const [n, f] of set) s[n - 1] = f;
  return s;
};

function mount(s: (string | null)[]) {
  const opened: string[] = [];
  let edits = 0;
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<QuickStrip slots={s} onOpen={(f) => opened.push(f)} onEdit={() => void edits++} />));
  return { opened, edits: () => edits };
}

const slotButtons = () => findAll(dom.container, (el) => hasClass(el, "quick-slot"));

describe("quick strip", () => {
  it("is not shown before a quick folder is set", () => {
    mount(slots());
    expect(findAll(dom.container, (el) => hasClass(el, "quick-strip"))).toHaveLength(0);
  });

  it("shows the set slots as drop targets and opens one on click", () => {
    const m = mount(slots([2, "D:\\Pics\\Ferie"], [5, "D:\\Pics\\Best"]));
    const b = slotButtons();
    expect(b.map((x) => x.getAttribute("data-drop-path"))).toEqual(["D:\\Pics\\Ferie", "D:\\Pics\\Best"]);
    expect(b[0].textContent).toBe("2Ferie");
    expect(b[1].getAttribute("aria-label")).toContain("Quick folder 5: Best");
    act(() => void emit(b[1], "click"));
    expect(m.opened).toEqual(["D:\\Pics\\Best"]);
  });

  it("folds away and remembers it", () => {
    mount(slots([1, "D:\\A"]));
    const toggle = findAll(dom.container, (el) => hasClass(el, "quick-strip-toggle"))[0];
    act(() => void emit(toggle, "click"));
    expect(slotButtons()).toHaveLength(0);
    expect(dom.storage.get("lumen.quickStrip.hidden")).toBe("1");
  });
});
