import { describe, expect, it } from "vitest";
import type { MediaError } from "../lib/types";
import { errorText, HEIF_STORE_URL, RAW_STORE_URL, thumbFailureText } from "./messages";

describe("errorText", () => {
  it("maps kinds to human text", () => {
    expect(errorText({ kind: "NotFound", message: "x" }, "open the folder", { folder: true })).toBe("Folder not found.");
    expect(errorText({ kind: "AccessDenied", message: "x" }, "open the folder", { folder: true })).toBe(
      "Access to this folder was denied.",
    );
    expect(errorText({ kind: "Io", message: "not a directory" }, "open the folder")).toBe(
      "Couldn't open the folder: not a directory",
    );
    expect(errorText({ kind: "DiskFull" }, "save the image")).toBe("The disk is full.");
    expect(errorText({ kind: "InUse", message: "x" }, "move a.jpg")).toBe(
      "Couldn't move a.jpg: the file is in use by another program.",
    );
  });
  it("names the file, not a folder, for file-level commands", () => {
    expect(errorText({ kind: "NotFound", message: "x" }, "save the screenshot")).toBe(
      "Couldn't save the screenshot: the file was not found.",
    );
    expect(errorText({ kind: "AccessDenied", message: "x" }, "load ratings")).toBe("Couldn't load ratings: access was denied.");
  });
  it("handles non-MediaError values", () => {
    expect(errorText("boom", "open the folder")).toBe("Couldn't open the folder: boom");
  });
});

describe("thumbFailureText", () => {
  it("maps each kind to short text", () => {
    expect(thumbFailureText({ kind: "Unsupported", message: "x" })).toEqual({ text: "Format not supported", storeUrl: null });
    expect(thumbFailureText({ kind: "Decode", message: "x" })).toEqual({ text: "Can't read this file", storeUrl: null });
    expect(thumbFailureText({ kind: "NotFound", message: "x" }).text).toBe("File not found");
    expect(thumbFailureText({ kind: "AccessDenied", message: "x" }).text).toBe("Access denied");
    expect(thumbFailureText({ kind: "InUse", message: "x" }).text).toBe("In use by another program");
    expect(thumbFailureText({ kind: "OnlineOnly", message: "x" })).toEqual({ text: "Only online", storeUrl: null });
    expect(thumbFailureText({ kind: "Io", message: "x" }).text).toBe("Can't read this file");
  });
  it("falls back for an unknown kind instead of throwing", () => {
    expect(thumbFailureText({ kind: "Weird", message: "x" } as unknown as MediaError)).toEqual({
      text: "Can't read this file",
      storeUrl: null,
    });
  });
  it("offers the Store link for a missing HEIF extension", () => {
    expect(thumbFailureText({ kind: "HeifExtensionMissing" })).toEqual({
      text: "Needs HEIF Image Extensions",
      storeUrl: HEIF_STORE_URL,
    });
    expect(thumbFailureText({ kind: "RawExtensionMissing" })).toEqual({ text: "Needs Raw Image Extension", storeUrl: RAW_STORE_URL });
  });
});
