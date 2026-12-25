import { describe, expect, it } from "vitest";
import type { PhotoInfo } from "../lib/api";
import { biasText, bytesText, clippedText, coordinateText, exposureText, infoRows, takenText } from "./photoInfo";

const NONE: PhotoInfo = {
  width: null, height: null, bytes: 1000, taken: null, camera: null, lens: null, focalMm: null, focal35mm: null,
  aperture: null, exposure: null, iso: null, flash: null, latitude: null, longitude: null, altitudeM: null, software: null,
  format: null, colorProfile: null, exposureBias: null, exposureProgram: null, metering: null, whiteBalance: null,
  artist: null, copyright: null, description: null, details: [],
};

describe("photo info wording", () => {
  it("compensation, mode, colour, credits and clipping", () => {
    expect(biasText(-2 / 3)).toBe("\u22120.7 EV");
    expect(biasText(1)).toBe("+1 EV");
    expect(biasText(0)).toBe("");
    expect(clippedText(4)).toBe("0.4 %");
    expect(clippedText(0)).toBe("");
    const rows = infoRows(
      {
        ...NONE,
        format: "HEIC",
        colorProfile: "Display P3",
        aperture: 1.8,
        exposureBias: -0.3,
        exposureProgram: "Aperture priority",
        metering: "Pattern",
        whiteBalance: "Auto",
        artist: "Ana Silva",
        copyright: "2026 Ana Silva",
      },
      Date.UTC(2026, 6, 14, 12),
    );
    const by = (label: string) => rows.find((r) => r.label === label)?.value;
    expect(by("File")).toBe("HEIC · 1 KB");
    expect(by("Modified")).toBeTruthy();
    expect(by("Colour")).toBe("Display P3");
    expect(by("Exposure")).toBe("f/1.8 · \u22120.3 EV");
    expect(by("Mode")).toBe("Aperture priority · Pattern metering · Auto white balance");
    expect(by("Artist")).toBe("Ana Silva");
    expect(by("Copyright")).toBe("2026 Ana Silva");
  });
  it("exposure, bytes and place", () => {
    expect(exposureText(0.004)).toBe("1/250 s");
    expect(exposureText(0.5)).toBe("0.5 s");
    expect(exposureText(2)).toBe("2 s");
    expect(exposureText(0.4)).toBe("0.4 s");
    expect(exposureText(0.3)).toBe("0.3 s");
    expect(exposureText(1 / 3)).toBe("1/3 s");
    expect(exposureText(0.0167)).toBe("1/60 s");
    expect(exposureText(0.03)).toBe("0.03 s");
    expect(exposureText(1 / 8000)).toBe("1/8000 s");
    expect(bytesText(8_400_000)).toBe("8.4 MB");
    expect(bytesText(640_000)).toBe("640 KB");
    expect(coordinateText(55.676, -12.5683)).toBe("55.67600° N, 12.56830° W");
  });
  it("dates fall back to the raw text", () => {
    expect(takenText("not a date")).toBe("not a date");
    expect(takenText("2026:07:14 18:22:05")).not.toBe("2026:07:14 18:22:05");
  });
  it("rows leave out what is unknown", () => {
    const rows = infoRows({
      ...NONE,
      width: 6000,
      height: 4000,
      bytes: 8_400_000,
      camera: "Canon EOS R6",
      focalMm: 35,
      aperture: 2.8,
      exposure: 0.004,
      iso: 400,
      flash: false,
    });
    expect(rows.map((r) => r.label)).toEqual(["Size", "File", "Camera", "Exposure", "Focal length", "Flash"]);
    expect(rows[0].value).toBe("6000 × 4000 · 24.0 MP");
    expect(rows[3].value).toBe("f/2.8 · 1/250 s · ISO 400");
  });
  it("a place below sea level keeps its sign", () => {
    const rows = infoRows({ ...NONE, latitude: 31.5, longitude: 35.5, altitudeM: -12.4 });
    expect(rows.find((r) => r.label === "Place")?.value).toBe("31.50000° N, 35.50000° E · -12 m");
  });
});
