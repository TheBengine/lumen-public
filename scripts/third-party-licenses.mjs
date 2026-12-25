// Writes THIRD-PARTY-LICENSES.txt: the licences of all code that is built into Lumen.
// Run `npm run licenses` after a dependency changes. Needs `npm ci` and Cargo.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const LICENSE_FILE = /^(licen[cs]e|copying|notice|unlicense|copyright)/i;

/** Native libraries inside a crate, with the files that hold their terms. */
const NATIVE = {
  "jpegxl-src": {
    libjxl: ["libjxl/LICENSE", "libjxl/PATENTS"],
    brotli: ["libjxl/third_party/brotli/LICENSE"],
    highway: ["libjxl/third_party/highway/LICENSE-BSD3"],
    skcms: ["libjxl/third_party/skcms/LICENSE"],
  },
  "opusic-sys": { opus: ["opus/COPYING"] },
  "libwebp-sys": { libwebp: ["vendor/COPYING", "vendor/PATENTS"] },
  "turbojpeg-sys": { "libjpeg-turbo": ["libjpeg-turbo/LICENSE.md", "libjpeg-turbo/README.ijg"] },
};

const read = (file) => readFileSync(file, "utf8").replace(/\r\n/g, "\n").trim();
const licenceFiles = (dir) =>
  readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && LICENSE_FILE.test(e.name) && !e.name.endsWith(".spdx"))
    .map((e) => join(dir, e.name));

const mit = (holders) => `MIT License

Copyright (c) ${holders}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.`;

/** The Rust packages in the program: no development-only ones, and only those for Windows. */
function crates() {
  const meta = JSON.parse(
    execFileSync(
      "cargo",
      ["metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc",
        "--manifest-path", join(root, "src-tauri", "Cargo.toml")],
      { maxBuffer: 1 << 28 },
    ).toString(),
  );
  const packages = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const found = new Set();
  const queue = [meta.resolve.root];
  while (queue.length) {
    const id = queue.pop();
    if (found.has(id)) continue;
    found.add(id);
    for (const d of nodes.get(id).deps) if (d.dep_kinds.some((k) => k.kind !== "dev")) queue.push(d.pkg);
  }
  found.delete(meta.resolve.root);
  return [...found].map((id) => packages.get(id));
}

const entries = []; // { name, licence, source, texts }
const rust = crates();
const dirOf = (p) => dirname(p.manifest_path);
const mpl = rust.filter((p) => p.license === "MPL-2.0").flatMap((p) => licenceFiles(dirOf(p))).map(read)
  .find((t) => t.startsWith("Mozilla Public License Version 2.0"));

for (const p of rust) {
  let texts = licenceFiles(dirOf(p)).map(read);
  if (!texts.length) {
    // The package names its licence but does not carry the text.
    const sibling = rust.find((q) => q !== p && q.repository === p.repository && licenceFiles(dirOf(q)).length);
    if (p.license === "MPL-2.0" && mpl) texts = [mpl];
    else if (sibling) texts = licenceFiles(dirOf(sibling)).map(read);
    else if (/\bMIT\b/.test(p.license)) texts = [mit(p.authors.map((a) => a.replace(/\s*<.*>/, "")).join(", ") || `the ${p.name} authors`)];
    else throw new Error(`No licence text for ${p.name} ${p.version} (${p.license})`);
  }
  entries.push({ name: `${p.name} ${p.version}`, licence: p.license ?? "see text", source: p.repository, texts });
  for (const [lib, files] of Object.entries(NATIVE[p.name] ?? {}))
    entries.push({ name: `${lib} (in ${p.name} ${p.version})`, licence: "see text", source: p.repository, texts: files.map((f) => read(join(dirOf(p), f))) });
}

const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8")).packages;
for (const [path, p] of Object.entries(lock)) {
  if (!path || p.dev) continue;
  const dir = join(root, path);
  if (!existsSync(dir)) throw new Error(`${path} is not installed: run npm ci first`);
  let texts = licenceFiles(dir).map(read);
  // Tauri's plugins name their licence but do not carry the text; Tauri's own package does.
  if (!texts.length && path.includes("@tauri-apps/")) texts = licenceFiles(join(root, "node_modules/@tauri-apps/api")).map(read);
  if (!texts.length) throw new Error(`No licence text for ${path}`);
  entries.push({ name: `${path.replace(/^.*node_modules\//, "")} ${p.version}`, licence: p.license, source: "https://www.npmjs.com", texts });
}

entries.sort((a, b) => (a.name.toLowerCase() < b.name.toLowerCase() ? -1 : 1));
const groups = new Map();
for (const e of entries) for (const t of e.texts) groups.set(t, [...(groups.get(t) ?? []), e.name]);

const line = "=".repeat(80);
writeFileSync(
  join(root, "THIRD-PARTY-LICENSES.txt"),
  `Lumen is built with the software listed here. Each part keeps its own licence.

The source of every Rust package, also those under MPL-2.0, is on https://crates.io.
This software is based in part on the work of the Independent JPEG Group.

${entries.map((e) => `${e.name}: ${e.licence}${e.source ? ` (${e.source})` : ""}`).join("\n")}

${[...groups].map(([text, names]) => `${line}\n${names.join(", ")}\n${line}\n\n${text}\n`).join("\n")}`,
);
console.log(`${entries.length} parts, ${groups.size} different texts`);
