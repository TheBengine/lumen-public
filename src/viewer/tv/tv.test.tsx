import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { findAll, installMiniDom } from "../../test/miniDom";
import type { Tv, TvStatus } from "./tvApi";
import type { TvControl } from "./useTv";

const calls: [string, unknown][] = [];
let tvs: Tv[] = [];
let tell: (s: TvStatus) => void = () => {};
/** Runs while `tv_play` is on its way. */
let during: () => void = () => {};
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (name: string, args: unknown) => {
    calls.push([name, args]);
    if (name === "tv_play") during();
    return name === "tv_search" ? tvs : name === "tv_play" ? 4 : null;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (_: string, cb: (e: { payload: TvStatus }) => void) => {
    tell = (payload) => cb({ payload });
    return () => {};
  },
}));

const dom = installMiniDom();
const { default: TvSection, TvNote } = await import("./TvSection");
const { useTv } = await import("./useTv");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root;
let tv: TvControl;
const local: string[] = [];
function Player() {
  tv = useTv("film.mkv", {
    now: () => 61,
    pause: () => local.push("pause"),
    back: (t) => local.push(`back ${t}`),
    audio: () => 1,
    subtitles: () => ({ file: "film.srt" }),
  });
  return (
    <>
      <TvNote tv={tv} />
      <TvSection tv={tv} />
    </>
  );
}
const stue: Tv = { id: "cast:1", name: "Stue", kind: "Chromecast" };
const news = (s: Partial<TvStatus>): TvStatus => ({ session: 4, tv: "Stue", state: "playing", time: 70, volume: 0.3, converting: false, withoutSubtitles: false, error: null, ...s });
const buttons = () => findAll(dom.container, (el) => el.tagName.toLowerCase() === "button").map((b) => b.textContent);
const orders = () => calls.filter(([n]) => n === "tv_order").map(([, a]) => a);

beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(async () => {
  calls.length = local.length = 0;
  tvs = [stue];
  during = () => {};
  root = createRoot(dom.container as unknown as HTMLElement);
  await act(async () => root.render(<Player />));
});
afterEach(() => act(() => root.unmount()));

const press = (label: string) =>
  act(async () => {
    const b = findAll(dom.container, (el) => el.tagName.toLowerCase() === "button" && el.textContent === label)[0];
    const props = Object.entries(b).find(([k]) => k.startsWith("__reactProps"))![1] as { onClick(): void };
    props.onClick();
  });

it("looks for televisions only when asked", async () => {
  expect(calls).toEqual([]);
  tvs = [stue, { ...stue, id: "dlna:1", kind: "DLNA" }];
  await press("Play on a TV…");
  expect(calls.map(([n]) => n)).toEqual(["tv_search"]);
  expect(buttons()).toEqual(["Look again", "Stue (Chromecast)", "Stue (DLNA)"]);
});

it("the player waits while the television plays, and goes on from there", async () => {
  await act(() => tv.start(stue));
  expect(calls).toEqual([["tv_play", { id: "cast:1", path: "film.mkv", at: 61, audio: 1, subtitles: { file: "film.srt" } }]]);
  expect(local).toEqual(["pause"]);
  await act(async () => tell(news({ session: 3, time: 5 })));
  expect(tv.status?.state).toBe("loading");
  await act(async () => tell(news({})));
  expect(tv.status?.time).toBe(70);
  expect(tv.volume?.volume).toBe(0.3);
  await act(async () => tv.toggle());
  await act(async () => tv.seek(300));
  expect(tv.status?.time).toBe(300);
  await act(async () => tell(news({ state: "paused" })));
  await act(async () => tv.toggle());
  await press("Stop");
  expect(orders()).toEqual([{ do: "pause" }, { do: "seek", to: 300 }, { do: "play" }, { do: "stop" }].map((order) => ({ session: 4, order })));
  await act(async () => tell(news({ state: "ended", time: 310 })));
  expect(tv.status).toBeNull();
  expect(local).toEqual(["pause", "back 310"]);
});

it("a failure that comes before the answer is not lost", async () => {
  during = () => tell(news({ state: "failed", error: "ffmpeg_missing", time: 61 }));
  await act(() => tv.start(stue));
  expect(tv.status).toBeNull();
  expect(dom.container.textContent).toContain("needs FFmpeg");
});

it("leaving the film stops the television", async () => {
  await act(() => tv.start(stue));
  act(() => root.unmount());
  expect(orders()).toEqual([{ session: 4, order: { do: "stop" } }]);
  root = createRoot(dom.container as unknown as HTMLElement);
});
