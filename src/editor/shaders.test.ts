import { expect, test } from "vitest";
import { BLUR_FRAG, COVER_FRAG, FULLSCREEN_VERT, PREVIEW_FRAG } from "./shaders";

test("every shader is GLSL ES 3.00 with the version on the first line", () => {
  for (const src of [FULLSCREEN_VERT, PREVIEW_FRAG, COVER_FRAG, BLUR_FRAG]) {
    expect(src.startsWith("#version 300 es\n")).toBe(true);
  }
});

test("the preview shader applies adjust() and maps output to source with the matrix uniform", () => {
  expect(PREVIEW_FRAG).toContain("vec3 adjust(vec3 c, vec4 a0, vec4 a1, vec4 a2)");
  expect(PREVIEW_FRAG).toContain("adjust(c, u_adjust[0], u_adjust[1], u_adjust[2])");
  expect(PREVIEW_FRAG).toContain("uniform mat3 u_matrix;");
  expect(PREVIEW_FRAG).toContain("u_matrix * vec3(");
  // Dim outside the crop to 40 %, darken the blur fill to 85 %.
  expect(PREVIEW_FRAG).toContain("0.4");
  expect(PREVIEW_FRAG).toContain("0.85");
});

test("black margins are not adjusted; the image and the blur fill are", () => {
  expect(PREVIEW_FRAG).toContain("vec3 a = adj(tex.rgb, before, q);");
  expect(PREVIEW_FRAG).toContain("adj(fill, before, q)");
  expect(PREVIEW_FRAG).not.toContain("outside");
});

test("transparent pixels are composited over white or a checkerboard after adjust()", () => {
  expect(PREVIEW_FRAG).toContain("uniform int u_flatten;");
  expect(PREVIEW_FRAG).toContain("mix(backdrop(p), a, tex.a)");
  // thumbs.rs CHECKER greys 0x9a and 0xb8.
  expect(PREVIEW_FRAG).toContain((0x9a / 255).toFixed(4));
  expect(PREVIEW_FRAG).toContain((0xb8 / 255).toFixed(4));
});

test("before/after: left of u_split the adjustments are off", () => {
  expect(PREVIEW_FRAG).toContain("uniform float u_split;");
  expect(PREVIEW_FRAG).toContain("bool before = p.x < u_split;");
  expect(PREVIEW_FRAG).toContain("return before ? c : clamp(curved(adjust(");
  // Curves sample texel centres of the 256-entry lookup.
  expect(PREVIEW_FRAG).toContain("vec3 t = c * (255.0 / 256.0) + 0.5 / 256.0;");
  // The vignette follows the output: the crop in Crop mode, the box in Fit mode.
  expect(PREVIEW_FRAG).toContain("vec2 q = u_mode == 0 ? (d - u_crop.xy) / u_crop.zw : d / u_box;");
  expect(PREVIEW_FRAG).toContain("* vignette(q, u_vignette)");
});

test("the cover pass samples through its own matrix; the blur pass reads weights", () => {
  expect(COVER_FRAG).toContain("uniform mat3 u_matrix;");
  expect(BLUR_FRAG).toContain("uniform float u_weights[65];");
});

test("clipping warnings: only the edited side, only the picture, the 8-bit rounding", () => {
  expect(PREVIEW_FRAG).toContain("uniform int u_clip;");
  expect(PREVIEW_FRAG).toContain("if (u_clip == 1 && !before && tex.a >= 0.5) a = clipped(a);");
  expect(PREVIEW_FRAG).toContain((254.5 / 255).toFixed(6));
  // --danger #ff8a80 and --accent #8fb3ff.
  expect(PREVIEW_FRAG).toContain(`vec3(1.0, ${(0x8a / 255).toFixed(4)}, ${(0x80 / 255).toFixed(4)})`);
  expect(PREVIEW_FRAG).toContain(`vec3(${(0x8f / 255).toFixed(4)}, ${(0xb3 / 255).toFixed(4)}, 1.0)`);
});
