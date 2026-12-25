import { beforeEach, describe, expect, it, vi } from "vitest";
import type { MediaProbe } from "../../lib/api";

const api = vi.hoisted(() => ({
  ffmpegStatus: vi.fn(),
  mediaProbe: vi.fn(),
}));
vi.mock("../../lib/api", () => api);

const probe: MediaProbe = { duration: 10, bitrate: null, container: "MKV", video: null, audio: [], subtitles: [], chapters: [] };

/** A fresh copy of the module: its FFmpeg status and probe cache start empty. */
async function load() {
  vi.resetModules();
  return import("./useMediaProbe");
}

beforeEach(() => {
  api.ffmpegStatus.mockReset().mockResolvedValue({ available: true, path: "ffmpeg.exe", version: "8.1" });
  api.mediaProbe.mockReset().mockResolvedValue(probe);
  vi.spyOn(console, "error").mockImplementation(() => {});
});

describe("probeFile", () => {
  it("probes a file once per version", async () => {
    const { probeFile } = await load();
    expect(await probeFile("a.mkv", 1)).toEqual({ state: "ready", probe });
    expect(await probeFile("a.mkv", 1)).toEqual({ state: "ready", probe });
    expect(api.mediaProbe).toHaveBeenCalledTimes(1);
    // A changed file is probed again.
    await probeFile("a.mkv", 2);
    expect(api.mediaProbe).toHaveBeenCalledTimes(2);
    // FFmpeg's status is asked once.
    expect(api.ffmpegStatus).toHaveBeenCalledTimes(1);
  });

  it("says FFmpeg is missing without asking for a probe", async () => {
    api.ffmpegStatus.mockResolvedValue({ available: false, path: null, version: null });
    const { probeFile } = await load();
    expect(await probeFile("a.mkv", 1)).toEqual({ state: "missing" });
    expect(api.mediaProbe).not.toHaveBeenCalled();
  });

  it("asks for FFmpeg's status again after the question failed", async () => {
    api.ffmpegStatus.mockRejectedValueOnce(new Error("not ready"));
    const { ffmpegAvailable } = await load();
    expect(await ffmpegAvailable()).toBe(false);
    expect(await ffmpegAvailable()).toBe(true);
  });

  it("does not keep a failed probe, so the next look tries again", async () => {
    api.mediaProbe.mockRejectedValueOnce({ kind: "Unsupported", message: "FFmpeg can't read this file" });
    const { probeFile } = await load();
    expect(await probeFile("a.mkv", 1)).toEqual({ state: "failed" });
    expect(await probeFile("a.mkv", 1)).toEqual({ state: "ready", probe });
    api.mediaProbe.mockRejectedValueOnce({ kind: "Unsupported", message: "ffmpeg_missing" });
    expect(await probeFile("b.mkv", 1)).toEqual({ state: "missing" });
  });

  it("keeps the 20 most recently used files", async () => {
    const { probeFile } = await load();
    for (let i = 0; i < 20; i++) await probeFile(`${i}.mkv`, 1);
    // Using the first again makes the second the oldest.
    await probeFile("0.mkv", 1);
    await probeFile("20.mkv", 1);
    expect(api.mediaProbe).toHaveBeenCalledTimes(21);
    await probeFile("0.mkv", 1);
    expect(api.mediaProbe).toHaveBeenCalledTimes(21);
    await probeFile("1.mkv", 1);
    expect(api.mediaProbe).toHaveBeenCalledTimes(22);
  });
});
