import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { formatLogArgs } from "./frontendLog";

describe("formatLogArgs", () => {
  it("joins strings, objects and errors", () => {
    const err = new Error("boom");
    err.stack = "Error: boom\n    at x";
    expect(formatLogArgs(["open_folder failed", { kind: "NotFound", message: "C:\\x" }])).toBe(
      'open_folder failed {"kind":"NotFound","message":"C:\\\\x"}',
    );
    expect(formatLogArgs([err])).toBe("Error: boom\n    at x");
  });

  it("survives circular objects and undefined", () => {
    const a: Record<string, unknown> = {};
    a.self = a;
    expect(formatLogArgs([a])).toBe("[object Object]");
    expect(formatLogArgs([undefined])).toBe("undefined");
  });
});
