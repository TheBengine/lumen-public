// The real ImageView in a minimal DOM: every photo opens with the whole picture on screen.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act, type CSSProperties } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../test/miniDom";
import type { Entry } from "../lib/types";
import type { FitMode, Size } from "./zoom";

const VIEW: Size = { w: 1920, h: 1080 };
let nat: Size = { w: 1, h: 1 };
let drawn: CSSProperties | null = null;
vi.mock("./Picture", () => ({
  useBoxSize: () => VIEW,
  usePicture: () => ({
    header: null, natU: nat, ready: true, shown: true, sourceW: 0, failure: null, requestFull() {},
    layers: (style: CSSProperties | null) => {
      drawn = style;
      return null;
    },
  }),
}));

const dom = installMiniDom();
const { default: ImageView } = await import("./ImageView");
const entry: Entry = { path: "C:\\p\\a.jpg", name: "a.jpg", kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: "a.jpg" };

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

/** The picture's edges on screen when it opens. */
function opened(size: Size, fitMode: FitMode, quarter = 0) {
  nat = size;
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<ImageView entry={entry} onBackgroundClick={() => {}} fitMode={fitMode} quarter={quarter} />));
  const [, tx, ty, scale] = /translate\((.+)px, (.+)px\).* scale\((.+)\)/.exec(String(drawn!.transform))!.map(Number);
  const shown = quarter % 2 ? { w: size.h, h: size.w } : size;
  const cx = tx + size.w / 2;
  const cy = ty + size.h / 2;
  const [w, h] = [shown.w * scale, shown.h * scale];
  return { left: cx - w / 2, right: cx + w / 2, top: cy - h / 2, bottom: cy + h / 2 };
}

describe("a photo opens whole", () => {
  const sizes: [string, Size][] = [
    ["24 MP landscape", { w: 6000, h: 4000 }],
    ["portrait", { w: 4000, h: 6000 }],
    ["tall phone screenshot", { w: 1440, h: 3200 }],
    ["very tall page", { w: 3000, h: 20_000 }],
    ["wide panorama", { w: 20_000, h: 3000 }],
  ];
  for (const mode of ["fill", "shrink"] as const) {
    for (const quarter of [0, 1]) {
      it.each(sizes)(`%s (${mode}, ${quarter} quarter turns)`, (_name, size) => {
        const r = opened(size, mode, quarter);
        expect(r.left).toBeGreaterThanOrEqual(-0.01);
        expect(r.top).toBeGreaterThanOrEqual(-0.01);
        expect(r.right).toBeLessThanOrEqual(VIEW.w + 0.01);
        expect(r.bottom).toBeLessThanOrEqual(VIEW.h + 0.01);
      });
    }
  }
});
