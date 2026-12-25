import { listen } from "@tauri-apps/api/event";

/**
 * Largest text factor applied. Windows allows 225 %, but Lumen's controls have fixed heights
 * (28-36 px hit targets) that clip text beyond about 150 %.
 */
export const MAX_TEXT_SCALE = 1.5;

/** The factor the page uses for a Windows text size (1 = 100 %); bad values fall back to 1. */
export function effectiveTextScale(factor: number): number {
  if (!Number.isFinite(factor) || factor < 1) return 1;
  return Math.min(factor, MAX_TEXT_SCALE);
}

/** Sets `--text-scale` on the root; every font size in the CSS is in rem and follows it. */
export function applyTextScale(factor: number, root: { style: { setProperty(name: string, value: string): void } } = document.documentElement) {
  root.style.setProperty("--text-scale", String(effectiveTextScale(factor)));
}

/** Windows' text size changed (Settings > Accessibility > Text size), from text_scale.rs. */
export const onTextScale = (cb: (factor: number) => void) => listen<number>("text-scale", (e) => cb(e.payload));
