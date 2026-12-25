import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// Most test files are plain functions and can share a worker, which saves starting one per file.
// Files that mock modules, fake timers or put a DOM on globalThis would leak into the next file
// there, so they get a worker of their own. Sorted by content: a new test needs no setup.
const NEEDS_ISOLATION = /\bvi\.|\bglobalThis\b|installMiniDom|react-dom/;

const files = readdirSync("src", { recursive: true, encoding: "utf8" })
  .filter((f) => /\.test\.tsx?$/.test(f))
  .map((f) => join("src", f).replaceAll("\\", "/"));
const isolated = files.filter((f) => NEEDS_ISOLATION.test(readFileSync(f, "utf8")));

export default defineConfig({
  plugins: [react()],
  test: {
    projects: [
      { extends: true, test: { name: "logic", include: ["src/**/*.test.{ts,tsx}"], exclude: isolated, isolate: false } },
      { extends: true, test: { name: "isolated", include: isolated } },
    ],
  },
});
