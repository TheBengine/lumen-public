import { describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { openTyped } from "./typedPath";

describe("typed paths", () => {
  it("open the path Rust expanded", async () => {
    invoke.mockImplementationOnce(() => Promise.resolve("C:\\Users\\b\\Pictures"));
    const open = vi.fn();
    await openTyped("%USERPROFILE%\\Pictures", open);
    expect(invoke).toHaveBeenLastCalledWith("expand_path", { typed: "%USERPROFILE%\\Pictures" });
    expect(open).toHaveBeenCalledWith("C:\\Users\\b\\Pictures");
  });

  it("open as typed when the expansion fails, and log it", async () => {
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    invoke.mockImplementationOnce(() => Promise.reject(new Error("ipc down")));
    const open = vi.fn();
    await openTyped("C:\\Photos", open);
    expect(open).toHaveBeenCalledWith("C:\\Photos");
    expect(err).toHaveBeenCalledTimes(1);
    err.mockRestore();
  });
});
