import { describe, expect, it } from "vitest";
import { ERROR_MS, INFO_MS, makeNote, pushNote, type NoteInput } from "./notifications";

const note = (id: number, text: string, extra: Omit<NoteInput, "text"> = {}) => makeNote(id, { text, ...extra });

describe("makeNote", () => {
  it("gives info 4 s, errors 10 s and sticky notes no timer", () => {
    expect(note(1, "a").ms).toBe(INFO_MS);
    expect(note(1, "a", { kind: "error" }).ms).toBe(ERROR_MS);
    expect(note(1, "a", { sticky: true }).ms).toBeNull();
    expect(note(1, "a", { ms: 6000 }).ms).toBe(6000);
    expect(note(1, "a").detail).toBeNull();
  });
});

describe("pushNote", () => {
  it("stacks newest last", () => {
    const list = pushNote(pushNote([], note(1, "a")), note(2, "b"));
    expect(list.map((n) => n.id)).toEqual([1, 2]);
  });

  it("replaces the same text instead of stacking a copy", () => {
    const list = pushNote(pushNote(pushNote([], note(1, "a")), note(2, "b")), note(3, "a"));
    expect(list.map((n) => n.id)).toEqual([2, 3]);
  });

  it("keeps an info and an error with the same text apart", () => {
    const list = pushNote(pushNote([], note(1, "a")), note(2, "a", { kind: "error" }));
    expect(list).toHaveLength(2);
  });

  it("replaces by key whatever the text", () => {
    const list = pushNote(pushNote([], note(1, "Moved 3 files", { key: "file" })), note(2, "Copied 1 file", { key: "file" }));
    expect(list.map((n) => n.text)).toEqual(["Copied 1 file"]);
  });

  it("drops the oldest timed note past three, keeping sticky ones", () => {
    let list = pushNote([], note(1, "cache", { sticky: true }));
    for (let i = 2; i <= 5; i++) list = pushNote(list, note(i, `n${i}`));
    expect(list.map((n) => n.id)).toEqual([1, 4, 5]);
  });

  it("drops the oldest sticky note when only sticky ones are left", () => {
    let list = pushNote([], note(1, "s1", { sticky: true }));
    list = pushNote(list, note(2, "s2", { sticky: true }));
    list = pushNote(list, note(3, "s3", { sticky: true }));
    list = pushNote(list, note(4, "s4", { sticky: true }));
    expect(list.map((n) => n.id)).toEqual([2, 3, 4]);
  });
});
