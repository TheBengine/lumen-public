// Tag changes made through the file actions tell the app, so the folder's tag filter can list them.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../test/miniDom";

const addTag = vi.fn<(paths: string[], name: string) => Promise<string>>();
const removeTag = vi.fn<(paths: string[], name: string) => Promise<null>>();
vi.mock("../lib/api", async (original) => ({
  ...(await original<typeof import("../lib/api")>()),
  addTag: (paths: string[], name: string) => addTag(paths, name),
  removeTag: (paths: string[], name: string) => removeTag(paths, name),
}));

const dom = installMiniDom();
const { useFileActions } = await import("./useFileActions");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  addTag.mockReset();
  removeTag.mockReset();
});

type Actions = ReturnType<typeof useFileActions>;

function mount(onTagsChanged: () => void, showMessage: (text: string, error?: boolean) => void = () => {}): Actions {
  let actions: Actions | null = null;
  function Probe() {
    actions = useFileActions({ targets: () => [], showMessage, openFolder: () => "C:\\pics", onTagsChanged });
    return null;
  }
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<Probe />));
  return actions!;
}

describe("tag changes", () => {
  it("report a stored tag and a removed tag", async () => {
    const changed = vi.fn();
    const actions = mount(changed);
    addTag.mockResolvedValue("Beach");
    removeTag.mockResolvedValue(null);
    await act(() => actions.addTag(["C:\\pics\\a.jpg"], "beach"));
    expect(changed).toHaveBeenCalledTimes(1);
    await act(() => actions.removeTag(["C:\\pics\\a.jpg"], "Beach"));
    expect(changed).toHaveBeenCalledTimes(2);
  });

  it("do not report a change that failed", async () => {
    const changed = vi.fn();
    const messages: string[] = [];
    const actions = mount(changed, (text) => messages.push(text));
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    addTag.mockRejectedValue({ kind: "Io", message: "locked" });
    removeTag.mockRejectedValue({ kind: "Io", message: "locked" });
    await act(() => actions.addTag(["C:\\pics\\b.jpg"], "beach"));
    await act(() => actions.removeTag(["C:\\pics\\b.jpg"], "beach"));
    quiet.mockRestore();
    expect(changed).not.toHaveBeenCalled();
    expect(messages).toHaveLength(2);
  });
});
