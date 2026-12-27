import { expect, it } from "vitest";
import { pictureBox } from "../player/picture";
import { enginePlace, engineVolume, nextQuarter, turned } from "./place";

const view = { w: 1000, h: 500 };
const film = { w: 1920, h: 1080 };
const place = (mode: Parameters<typeof pictureBox>[3], zoom = 1, pan = { x: 0, y: 0 }, deg = 0) => {
  const v = turned(film, deg);
  const box = pictureBox(view, v, v.w / v.h, mode, zoom, pan, 1);
  if (!box) throw new Error("no box");
  return { box, set: Object.fromEntries(enginePlace(view, box, mode, deg)) };
};
/** Where mpv would draw it: fitted, scaled by 2^zoom, moved by a share of the scaled size. */
const drawn = (ratio: number, set: Record<string, string>) => {
  const w = Math.min(view.w, view.h * ratio) * 2 ** Number(set["video-zoom"]);
  const h = w / ratio;
  return { left: (view.w - w) / 2 + Number(set["video-pan-x"]) * w, top: (view.h - h) / 2 + Number(set["video-pan-y"]) * h, width: w, height: h };
};

it("leaves a fitted picture to mpv", () => {
  expect(place("fit").set).toEqual({ "video-aspect-override": "no", "video-zoom": "0", "video-pan-x": "0", "video-pan-y": "0" });
});

it("lands on the player's own box in every mode, zoomed, dragged and turned", () => {
  for (const mode of ["fit", "fill", "native", "16:9", "4:3", "2.35:1", "1.85:1"] as const) {
    for (const zoom of [1, 1.75, 4]) {
      for (const deg of [0, 90]) {
        const { box, set } = place(mode, zoom, { x: 40, y: -25 }, deg);
        const got = drawn(box.width / box.height, set);
        for (const k of ["left", "top", "width", "height"] as const) expect(Math.abs(got[k] - box[k]), `${mode} ${zoom} ${deg} ${k}`).toBeLessThan(0.1);
      }
    }
  }
});

it("turns a forced shape the way mpv applies it, before turning the picture", () => {
  expect(place("16:9").set["video-aspect-override"]).toBe("1.77778");
  expect(place("16:9", 1, { x: 0, y: 0 }, 90).set["video-aspect-override"]).toBe("0.5625");
});

it("turns both ways round", () => {
  expect(nextQuarter(270, 1)).toBe(0);
  expect(nextQuarter(0, -1)).toBe(270);
});

it("maps the linear slider to mpv's cubic volume", () => {
  expect(engineVolume(1)).toBe("100.00");
  expect(engineVolume(0)).toBe("0.00");
  expect((Number(engineVolume(0.5)) / 100) ** 3).toBeCloseTo(0.5, 3);
});
