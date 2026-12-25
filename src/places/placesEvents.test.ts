import { describe, expect, it } from "vitest";
import { announcePlacesChange, onPlacesChange, type PlacesChange } from "./placesEvents";

describe("places changes", () => {
  it("reach every listener until it stops listening", () => {
    const a: PlacesChange[] = [];
    const b: PlacesChange[] = [];
    const stopA = onPlacesChange((c) => a.push(c));
    const stopB = onPlacesChange((c) => b.push(c));
    announcePlacesChange({ kind: "recent" });
    stopA();
    announcePlacesChange({ kind: "pins", pinned: [{ path: "D:\\Work", label: "Work" }] });
    stopB();
    announcePlacesChange({ kind: "recent" });
    expect(a).toEqual([{ kind: "recent" }]);
    expect(b).toEqual([{ kind: "recent" }, { kind: "pins", pinned: [{ path: "D:\\Work", label: "Work" }] }]);
  });
});
