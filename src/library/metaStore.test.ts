import { beforeEach, describe, expect, it, vi } from "vitest";
import { metaStore } from "./metaStore";

const m = (stars: number, rejected = false) => ({ stars, rejected, tags: [] as string[] });
const A = "C:\\p\\a.jpg";
const B = "C:\\p\\b.jpg";

describe("metaStore", () => {
  beforeEach(() => metaStore.clear());

  it("setMany stores by normalised path; empty meta means none", () => {
    metaStore.setMany({ "C:/Pics/A.jpg": m(3), "C:\\pics\\b.jpg": m(0) });
    expect(metaStore.get("c:\\pics\\a.jpg")?.stars).toBe(3);
    expect(metaStore.get("C:\\pics\\b.jpg")).toBeUndefined();
  });

  it("patch notifies only subscribers of changed paths", () => {
    metaStore.setMany({ [A]: m(1), [B]: m(2) });
    const a = vi.fn();
    const b = vi.fn();
    const all = vi.fn();
    metaStore.subscribe(a, A);
    metaStore.subscribe(b, B);
    metaStore.subscribe(all);
    metaStore.patch([A], (cur) => ({ ...(cur ?? m(0)), stars: 4 }));
    expect(a).toHaveBeenCalledTimes(1);
    expect(b).not.toHaveBeenCalled();
    expect(all).toHaveBeenCalledTimes(1);
    expect(metaStore.get(A)?.stars).toBe(4);
  });

  it("patch with an unchanged result does not notify", () => {
    metaStore.setMany({ [A]: m(1) });
    const a = vi.fn();
    metaStore.subscribe(a, A);
    metaStore.patch([A], (cur) => ({ ...cur! }));
    expect(a).not.toHaveBeenCalled();
  });

  it("moved pairs re-key meta", () => {
    metaStore.setMany({ [A]: m(5, true) });
    const old = vi.fn();
    const nu = vi.fn();
    metaStore.subscribe(old, A);
    metaStore.subscribe(nu, "C:\\q\\a.jpg");
    metaStore.moved([[A, "C:\\q\\a.jpg"]]);
    expect(metaStore.get(A)).toBeUndefined();
    expect(metaStore.get("C:\\q\\a.jpg")).toMatchObject({ stars: 5, rejected: true });
    expect(old).toHaveBeenCalled();
    expect(nu).toHaveBeenCalled();
  });

  it("prune keeps only direct children of the folder", () => {
    metaStore.setMany({ [A]: m(1), "C:\\q\\b.jpg": m(1), "C:\\p\\s\\c.jpg": m(1) });
    metaStore.prune("C:\\p");
    expect(metaStore.get(A)).toBeDefined();
    expect(metaStore.get("C:\\q\\b.jpg")).toBeUndefined();
    expect(metaStore.get("C:\\p\\s\\c.jpg")).toBeUndefined();
  });

  it("a patch made during an in-flight load survives the load", () => {
    metaStore.setMany({ [A]: m(1) });
    const token = metaStore.beginLoad();
    metaStore.patch([A], () => m(5));
    metaStore.setMany({ [A]: m(1), [B]: m(2) }, token);
    expect(metaStore.get(A)?.stars).toBe(5);
    expect(metaStore.get(B)?.stars).toBe(2);
  });

  it("version ignores tag-only changes", () => {
    metaStore.setMany({ [A]: m(1) });
    const v = metaStore.version();
    metaStore.patch([A], (cur) => ({ ...cur!, tags: ["x"] }));
    expect(metaStore.version()).toBe(v);
    metaStore.patch([A], (cur) => ({ ...cur!, stars: 2 }));
    expect(metaStore.version()).toBeGreaterThan(v);
  });

  it("version grows on every change", () => {
    const v = metaStore.version();
    metaStore.setMany({ [A]: m(1) });
    expect(metaStore.version()).toBeGreaterThan(v);
  });
});
