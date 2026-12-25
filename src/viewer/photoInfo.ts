// How the info panel words a photo's EXIF.
import type { PhotoInfo } from "../lib/api";

export interface InfoRow {
  label: string;
  value: string;
}

/**
 * "1/250 s", "0.4 s", "2 s". A fraction only when the time really is one over a whole number
 * (within 1 %): 4/10 s is "0.4 s", not "1/3 s".
 */
export function exposureText(seconds: number): string {
  if (seconds <= 0 || !Number.isFinite(seconds)) return "";
  if (seconds < 0.5) {
    const inverse = 1 / seconds;
    const n = Math.round(inverse);
    if (n >= 2 && Math.abs(inverse - n) <= inverse * 0.01) return `1/${n} s`;
  }
  return `${Number(seconds >= 0.1 ? seconds.toFixed(1) : seconds.toPrecision(2))} s`;
}

/** "8.4 MB", "640 KB". */
export function bytesText(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)} GB`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(n / 1e3))} KB`;
}

/** EXIF "2026:07:14 18:22:05" as a local date and time; the raw text when it doesn't parse. */
export function takenText(raw: string): string {
  const m = /^(\d{4}):(\d{2}):(\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?/.exec(raw);
  if (!m) return raw;
  const d = new Date(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +(m[6] ?? 0));
  if (Number.isNaN(d.getTime())) return raw;
  return d.toLocaleString(undefined, { dateStyle: "long", timeStyle: "short" });
}

export function coordinateText(lat: number, lon: number): string {
  const f = (v: number, pos: string, neg: string) => `${Math.abs(v).toFixed(5)}° ${v >= 0 ? pos : neg}`;
  return `${f(lat, "N", "S")}, ${f(lon, "E", "W")}`;
}

/** "+0.7 EV", "−1 EV" (one decimal, a real minus sign); nothing for 0. */
export function biasText(ev: number): string {
  if (!Number.isFinite(ev) || Math.abs(ev) < 0.05) return "";
  const v = Number(Math.abs(ev).toFixed(1));
  return `${ev > 0 ? "+" : "\u2212"}${v} EV`;
}

/** "0.4 %" of pixels clipped, or nothing below 0.1 %. */
export const clippedText = (tenths: number) => (tenths > 0 ? `${tenths / 10} %` : "");

export function infoRows(i: PhotoInfo, modifiedMs?: number): InfoRow[] {
  const rows: InfoRow[] = [];
  const add = (label: string, value: string | null | undefined) => {
    if (value) rows.push({ label, value });
  };
  add("Taken", i.taken ? takenText(i.taken) : null);
  if (i.width && i.height) {
    const mp = (i.width * i.height) / 1e6;
    add("Size", `${i.width} × ${i.height} · ${mp >= 1 ? `${mp.toFixed(1)} MP` : `${Math.round(mp * 1000) / 1000} MP`}`);
  }
  add("File", [i.format, bytesText(i.bytes)].filter(Boolean).join(" · "));
  if (modifiedMs) add("Modified", new Date(modifiedMs).toLocaleString(undefined, { dateStyle: "long", timeStyle: "short" }));
  add("Colour", i.colorProfile);
  add("Camera", i.camera);
  add("Lens", i.lens);
  const exposure = [
    i.aperture ? `f/${Number(i.aperture.toFixed(1))}` : "",
    i.exposure ? exposureText(i.exposure) : "",
    i.iso ? `ISO ${i.iso}` : "",
    i.exposureBias !== null && i.exposureBias !== undefined ? biasText(i.exposureBias) : "",
  ].filter(Boolean);
  add("Exposure", exposure.join(" · "));
  add(
    "Mode",
    [i.exposureProgram, i.metering ? `${i.metering} metering` : "", i.whiteBalance ? `${i.whiteBalance} white balance` : ""]
      .filter(Boolean)
      .join(" · "),
  );
  if (i.focalMm) add("Focal length", `${Number(i.focalMm.toFixed(1))} mm${i.focal35mm ? ` (${i.focal35mm} mm full-frame)` : ""}`);
  if (i.flash !== null && i.flash !== undefined) add("Flash", i.flash ? "Fired" : "Off");
  if (i.latitude !== null && i.longitude !== null && i.latitude !== undefined && i.longitude !== undefined) {
    add("Place", coordinateText(i.latitude, i.longitude) + (i.altitudeM ? ` · ${Math.round(i.altitudeM)} m` : ""));
  }
  add("Software", i.software);
  add("Description", i.description);
  add("Artist", i.artist);
  add("Copyright", i.copyright);
  return rows;
}
