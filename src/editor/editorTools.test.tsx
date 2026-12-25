// The editor's tool components under the real React reconciler (in a minimal DOM): the histogram
// panel, the before/after divider, the level tool, presets, the tone curve, a slider's typed
// value and the panel's header actions.
import { afterEach, beforeAll, describe, expect, test, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, MiniElement } from "../test/miniDom";
import type { Histogram } from "../lib/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));

const dom = installMiniDom();
const { default: HistogramView, clippedShare, histogramPath } = await import("./HistogramView");
const { default: CompareSplit } = await import("./CompareSplit");
const { default: LevelTool } = await import("./LevelTool");
const { default: Presets } = await import("./Presets");
const { default: CurveEditor } = await import("./CurveEditor");
const { default: Slider } = await import("./Slider");
const { default: EditPanel } = await import("./EditPanel");
const { emptyCurves } = await import("./curve");
const { defaultRecipe } = await import("./recipe");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});
const render = (el: React.ReactElement) => {
  root ??= createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(el));
};
const one = (cls: string): MiniElement => {
  const found = findAll(dom.container, (e) => hasClass(e, cls));
  expect(found, cls).toHaveLength(1);
  return found[0];
};
/** A layer of this size at the page's origin. */
const sized = (el: MiniElement, width: number, height: number) => {
  (el as unknown as { getBoundingClientRect(): DOMRect }).getBoundingClientRect = () =>
    ({ left: 0, top: 0, width, height, right: width, bottom: height, x: 0, y: 0 }) as DOMRect;
  const captured = new Set<number>();
  Object.assign(el, {
    setPointerCapture: (id: number) => captured.add(id),
    releasePointerCapture: (id: number) => captured.delete(id),
    hasPointerCapture: (id: number) => captured.has(id),
  });
};

const hist = (patch: Partial<Histogram> = {}): Histogram => ({
  r: Array(256).fill(1),
  g: Array(256).fill(1),
  b: Array(256).fill(1),
  l: Array.from({ length: 256 }, (_, i) => i),
  total: 10000,
  clippedHigh: 0,
  clippedLow: 0,
  ...patch,
});

describe("histogram", () => {
  test("the path covers 256 bins and the end spikes don't set the scale", () => {
    const bins = Array(256).fill(4);
    bins[255] = 1e6;
    const d = histogramPath(bins);
    expect(d.startsWith("M0 48")).toBe(true);
    expect(d.endsWith("L256 48Z")).toBe(true);
    expect(d).toContain("L1 0L2 0"); // an inner bin at the full height
    expect(histogramPath([1, 2])).toBe("");
    expect(histogramPath(Array(256).fill(0))).toContain("L0 48");
  });

  test("clipped shares under 0.05 % are not shown", () => {
    expect(clippedShare(4, 10000)).toBeNull();
    expect(clippedShare(42, 10000)).toBe("0.4 %");
    expect(clippedShare(2500, 10000)).toBe("25 %");
    expect(clippedShare(1, 0)).toBeNull();
  });

  test("the panel shows the clipping and toggles the warning", () => {
    const onClip = vi.fn();
    render(<HistogramView histogram={hist({ clippedHigh: 120, clippedLow: 30 })} clip={false} onClip={onClip} />);
    expect(one("histogram-note").textContent).toBe("Shadows clipped 0.3 % · Highlights clipped 1.2 %");
    const button = one("section-action");
    expect(button.getAttribute("aria-pressed")).toBe("false");
    act(() => void emit(button, "click"));
    expect(onClip).toHaveBeenCalledTimes(1);
    render(<HistogramView histogram={hist()} clip={true} onClip={onClip} />);
    expect(one("histogram-note").textContent).toBe("No clipping");
    expect(one("section-action").getAttribute("aria-pressed")).toBe("true");
    expect(findAll(dom.container, (e) => e.nodeName === "PATH")).toHaveLength(1);
    render(<HistogramView histogram={null} clip={false} onClip={onClip} />);
    expect(findAll(dom.container, (e) => e.nodeName === "PATH")).toHaveLength(0);
  });
});

describe("before/after divider", () => {
  test("arrow keys move it (and stop there), Home and End go to the ends", () => {
    const onSplit = vi.fn();
    render(<CompareSplit split={0.5} onSplit={onSplit} />);
    const divider = one("compare-divider");
    expect(divider.getAttribute("role")).toBe("separator");
    expect(divider.getAttribute("aria-valuenow")).toBe("50");
    act(() => void emit(divider, "keydown", { key: "ArrowRight" }));
    expect(onSplit).toHaveBeenLastCalledWith(0.52);
    act(() => void emit(divider, "keydown", { key: "ArrowLeft", shiftKey: true }));
    expect(onSplit).toHaveBeenLastCalledWith(0.4);
    act(() => void emit(divider, "keydown", { key: "End" }));
    expect(onSplit).toHaveBeenLastCalledWith(1);
    onSplit.mockClear();
    act(() => void emit(divider, "keydown", { key: "Enter" }));
    expect(onSplit).not.toHaveBeenCalled();
    expect(one("compare-before").textContent).toBe("Before");
    expect(one("compare-after").textContent).toBe("After");
  });

  test("dragging puts it under the pointer, clamped to the stage", () => {
    const onSplit = vi.fn();
    render(<CompareSplit split={0.5} onSplit={onSplit} />);
    sized(one("compare-layer"), 800, 600);
    const divider = one("compare-divider");
    sized(divider, 28, 600);
    act(() => void emit(divider, "pointerdown", { pointerId: 1, clientX: 400 }));
    act(() => void emit(divider, "pointermove", { pointerId: 1, clientX: 200 }));
    expect(onSplit).toHaveBeenLastCalledWith(0.25);
    act(() => void emit(divider, "pointermove", { pointerId: 1, clientX: 900 }));
    expect(onSplit).toHaveBeenLastCalledWith(1);
    act(() => void emit(divider, "pointerup", { pointerId: 1, clientX: 900 }));
    onSplit.mockClear();
    act(() => void emit(divider, "pointermove", { pointerId: 1, clientX: 100 }));
    expect(onSplit).not.toHaveBeenCalled();
  });
});

test("the level tool reports the drawn line", () => {
  const onLine = vi.fn();
  render(<LevelTool onLine={onLine} />);
  const layer = one("level-layer");
  sized(layer, 800, 600);
  act(() => void emit(layer, "pointerdown", { pointerId: 3, clientX: 100, clientY: 300 }));
  act(() => void emit(layer, "pointermove", { pointerId: 3, clientX: 500, clientY: 320 }));
  expect(findAll(dom.container, (e) => e.nodeName === "LINE")).toHaveLength(1);
  act(() => void emit(layer, "pointerup", { pointerId: 3, clientX: 500, clientY: 320 }));
  expect(onLine).toHaveBeenCalledWith(400, 20);
  expect(findAll(dom.container, (e) => e.nodeName === "LINE")).toHaveLength(0);
  // A cancelled drag reports nothing.
  act(() => void emit(layer, "pointerdown", { pointerId: 4, clientX: 100, clientY: 100 }));
  act(() => void emit(layer, "pointercancel", { pointerId: 4, clientX: 400, clientY: 100 }));
  expect(onLine).toHaveBeenCalledTimes(1);
});

test("presets: hover previews, a click applies, Delete asks before removing your own, Save current opens a name field", async () => {
  const calls: string[] = [];
  const preset = (name: string, builtIn: boolean) => ({ name, builtIn, recipe: { ...defaultRecipe(), warmth: 0.3 } });

  const draw = (canSave: boolean) =>
    render(
      <Presets
        presets={[preset("Warm", true), preset("Mine", false)]}
        onPreview={(p) => calls.push(`preview ${p?.name ?? "-"}`)}
        onApply={(p) => calls.push(`apply ${p.name}`)}
        onSave={async (n) => (calls.push(`save ${n}`), false)}
        onDelete={(n) => calls.push(`delete ${n}`)}
        canSave={canSave}
      />,
    );
  draw(false);
  const chips = () => findAll(dom.container, (e) => hasClass(e, "chip") && !hasClass(e, "preset-remove"));
  const byLabel = (label: string) => findAll(dom.container, (e) => e.getAttribute("aria-label") === label);
  const button = (text: string) => findAll(dom.container, (e) => hasClass(e, "btn") && e.textContent === text)[0];
  expect(chips().map((c) => c.textContent)).toEqual(["Warm", "Mine", "Save current…"]);
  expect(chips()[2].getAttribute("disabled")).not.toBeNull();
  // Only your own preset has a remove button, named for screen readers.
  expect(findAll(dom.container, (e) => hasClass(e, "preset-remove")).map((e) => e.getAttribute("aria-label"))).toEqual(["Delete preset Mine"]);
  const [warm, mine] = chips();
  // React makes mouseenter from the mouseout of what the pointer left (here: outside the tree).
  act(() => void emit(dom.container, "mouseout", { relatedTarget: warm }));
  act(() => void emit(warm, "mouseout", { relatedTarget: dom.container }));
  act(() => void emit(warm, "click"));
  act(() => void emit(warm, "keydown", { key: "Delete" }));
  expect(byLabel("Delete preset")).toHaveLength(0);
  // Backspace on your own preset asks; Cancel (focused first) and Escape keep it.
  act(() => void emit(mine, "keydown", { key: "Backspace" }));
  expect(byLabel("Delete preset")).toHaveLength(1);
  expect(dom.document.activeElement).toBe(button("Cancel"));
  act(() => void emit(button("Cancel"), "click"));
  expect(byLabel("Delete preset")).toHaveLength(0);
  act(() => void emit(byLabel("Delete preset Mine")[0], "click"));
  act(() => void emit(button("Delete"), "keydown", { key: "Escape" }));
  expect(byLabel("Delete preset")).toHaveLength(0);
  expect(calls).toEqual(["preview Warm", "preview -", "preview -", "apply Warm", "preview -", "preview -"]);
  // The remove button, then Delete: removed.
  calls.length = 0;
  act(() => void emit(byLabel("Delete preset Mine")[0], "click"));
  expect(findAll(dom.container, (e) => hasClass(e, "preset-ask"))[0].textContent).toBe("Delete preset Mine?");
  act(() => void emit(button("Delete"), "click"));
  expect(calls).toEqual(["preview -", "delete Mine"]);
  expect(byLabel("Delete preset")).toHaveLength(0);

  calls.length = 0;
  draw(true);
  act(() => void emit(chips()[2], "click"));
  const field = findAll(dom.container, (e) => e.getAttribute("aria-label") === "Preset name")[0];
  expect(field).toBeDefined();
  // An empty name cannot be saved; Escape leaves the naming (miniDom has no text input events).
  const save = findAll(dom.container, (e) => hasClass(e, "btn") && e.textContent === "Save")[0];
  expect(save.getAttribute("disabled")).not.toBeNull();
  await act(async () => void emit(field, "keydown", { key: "Enter" }));
  expect(calls).toEqual([]);
  act(() => void emit(field, "keydown", { key: "Escape" }));
  expect(findAll(dom.container, (e) => e.getAttribute("aria-label") === "Preset name")).toHaveLength(0);
});

test("curve editor: arrows move a point, a press on the plot adds one, Delete removes it", () => {
  const calls: { kind: string; rgb?: number[][]; r?: number[][] }[] = [];
  const draw = (curve = emptyCurves(), disabled = false) =>
    render(
      <CurveEditor
        curve={curve}
        onLive={(c) => calls.push({ kind: "live", rgb: c.rgb, r: c.r })}
        onCommit={() => calls.push({ kind: "commit" })}
        onChange={(c) => calls.push({ kind: "change", rgb: c.rgb, r: c.r })}
        disabled={disabled}
      />,
    );
  draw();
  const points = () => findAll(dom.container, (e) => hasClass(e, "curve-hit"));
  expect(points()).toHaveLength(2);
  act(() => void emit(points()[0], "keydown", { key: "ArrowUp" }));
  act(() => void emit(points()[0], "keyup", { key: "ArrowUp" }));
  expect(calls).toEqual([{ kind: "live", rgb: [[0, 0.01], [1, 1]], r: [] }, { kind: "commit" }]);
  // Ends cannot be removed.
  calls.length = 0;
  act(() => void emit(points()[1], "keydown", { key: "Delete" }));
  expect(calls).toEqual([]);
  // A press in the middle of a 256 px plot adds a point there and drags it.
  const plot = one("curve-plot");
  sized(plot, 256, 256);
  (plot as unknown as { getBoundingClientRect(): DOMRect }).getBoundingClientRect = () =>
    ({ left: 0, top: 0, width: 256, height: 256, right: 256, bottom: 256, x: 0, y: 0 }) as DOMRect;
  act(() => void emit(plot, "pointerdown", { pointerId: 1, clientX: 128, clientY: 64 }));
  expect(calls[calls.length - 1]).toEqual({ kind: "live", rgb: [[0, 0], [0.5, 0.75], [1, 1]], r: [] });
  act(() => void emit(plot, "pointerup", { pointerId: 1, clientX: 128, clientY: 64 }));
  expect(calls[calls.length - 1]).toEqual({ kind: "commit" });
  // On the red channel, Delete removes an inner point (one undo step).
  draw({ ...emptyCurves(), r: [[0, 0], [0.5, 0.75], [1, 1]] });
  act(() => void emit(findAll(dom.container, (e) => hasClass(e, "chip") && e.textContent === "Red")[0], "click"));
  expect(points()).toHaveLength(3);
  act(() => void emit(points()[1], "keydown", { key: "Delete" }));
  expect(calls[calls.length - 1]).toEqual({ kind: "change", rgb: [], r: [] });

  // Not editable (the image failed or is loading): shown, but no input changes it.
  calls.length = 0;
  draw({ ...emptyCurves(), rgb: [[0, 0], [0.5, 0.75], [1, 1]] }, true);
  const still = one("curve-plot");
  sized(still, 256, 256);
  expect(hasClass(still, "is-disabled")).toBe(true);
  act(() => void emit(still, "pointerdown", { pointerId: 2, clientX: 64, clientY: 200 }));
  act(() => void emit(still, "pointerup", { pointerId: 2, clientX: 64, clientY: 200 }));
  act(() => void emit(points()[1], "pointerdown", { pointerId: 3 }));
  act(() => void emit(points()[1], "keydown", { key: "ArrowUp" }));
  act(() => void emit(points()[1], "keyup", { key: "ArrowUp" }));
  act(() => void emit(points()[1], "keydown", { key: "Delete" }));
  act(() => void emit(points()[1], "dblclick"));
  expect(calls).toEqual([]);
  expect(points().every((p) => p.getAttribute("tabindex") === null)).toBe(true);
  expect(findAll(dom.container, (e) => hasClass(e, "chip") && e.textContent === "Reset")[0].getAttribute("disabled")).not.toBeNull();
});

describe("slider: a typed value", () => {
  /** Types into a text field as a browser does: past the value tracker React keeps on the element. */
  const typeInto = (el: MiniElement, text: string) => {
    // A field without a type attribute is a text field (React reads the property).
    Object.assign(el, { type: "text" });
    Object.getOwnPropertyDescriptor(MiniElement.prototype, "value")!.set!.call(el, text);
    act(() => void emit(el, "input"));
  };
  const setup = () => {
    const calls: string[] = [];
    render(
      <Slider label="Exposure" value={0} min={-100} max={100} step={1} format={String} onLive={(v) => calls.push(`live ${v}`)} onCommit={() => calls.push("commit")} />,
    );
    act(() => void emit(one("slider-value"), "click"));
    const field = one("slider-type");
    expect(dom.document.activeElement).toBe(field);
    return { calls, field };
  };

  test("Escape reverts it: nothing changes and no undo step", () => {
    const { calls, field } = setup();
    typeInto(field, "80");
    act(() => void emit(field, "keydown", { key: "Escape" }));
    expect(calls).toEqual([]);
    expect(findAll(dom.container, (e) => hasClass(e, "slider-type"))).toHaveLength(0);
  });

  test("Enter sets it once (one undo step), and so does leaving the field", () => {
    const { calls, field } = setup();
    typeInto(field, "80");
    act(() => void emit(field, "keydown", { key: "Enter" }));
    expect(calls).toEqual(["live 80", "commit"]);
    calls.length = 0;
    act(() => void emit(one("slider-value"), "click"));
    const again = one("slider-type");
    typeInto(again, "-20");
    act(() => again.blur());
    expect(calls).toEqual(["live -20", "commit"]);
  });
});

test("the Light and Color headers' Auto buttons have names of their own", () => {
  render(
    <EditPanel
      recipe={defaultRecipe()}
      size={[400, 300]}
      disabled={false}
      onLive={() => {}}
      onCommit={() => {}}
      onChange={() => {}}
      onAuto={() => {}}
      onAutoWhite={() => {}}
    />,
  );
  const auto = findAll(dom.container, (e) => hasClass(e, "section-action"));
  expect(auto.map((e) => [e.textContent, e.getAttribute("aria-label")])).toEqual([
    ["Auto", "Auto light and color (A)"],
    ["Auto", "Auto white balance (Shift+A)"],
  ]);
});
