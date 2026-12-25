// GLSL ES 3.00 sources for the editor preview. Pure strings: compiled by gl.ts.
// Pixel coordinates are top-down with centres at +0.5 (conventions.md): p = (fragX, height − fragY).
import { ADJUST_GLSL } from "./adjust";

/** One triangle covering the viewport; the fragment shaders work from gl_FragCoord. */
export const FULLSCREEN_VERT = `#version 300 es
void main() {
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
`;

/**
 * The preview. Display pixel d = (p − offset) / scale; source pixel = u_matrix · d.
 * u_mode 0 (Crop): outside the image is the app background, outside the crop is dimmed to 40 %.
 * u_mode 1/2 (Fit): outside the image is black / the blur fill (darkened to 85 %).
 * adjust() runs on the image and on the blur fill; black margins stay pure black (as in render.rs).
 * Transparent pixels show white when the output is flattened (u_flatten 1), else a checkerboard of
 * u_checker device pixels.
 */
export const PREVIEW_FRAG = `#version 300 es
precision highp float;
uniform sampler2D u_image;
uniform sampler2D u_fill;
uniform mat3 u_matrix;
uniform vec2 u_source;
uniform vec2 u_box;
uniform vec3 u_place;
uniform float u_height;
uniform int u_mode;
uniform vec4 u_crop;
uniform vec4 u_adjust[3];
uniform vec3 u_bg;
uniform int u_flatten;
uniform float u_checker;
uniform float u_split;
uniform int u_clip;
uniform float u_vignette;
uniform sampler2D u_curve;
uniform int u_curveOn;
out vec4 outColor;

${ADJUST_GLSL}
// What shows through transparent pixels: white when the saved file is flattened onto white
// (JPEG, BMP), else the viewer's mid-grey checkerboard (thumbs.rs CHECKER).
vec3 backdrop(vec2 p) {
  if (u_flatten == 1) return vec3(1.0);
  vec2 q = floor(p / u_checker);
  return mod(q.x + q.y, 2.0) < 1.0 ? vec3(0.6039) : vec3(0.7216);
}

// Left of u_split (device px; -1: nowhere) the picture is shown before the light and colour edits.
// q: the place in the output (the crop, or the Fit box), for the vignette.
// The tone curves (u_curve: 256 texels, channel(master(v)) per channel), as curve.rs.
vec3 curved(vec3 c) {
  if (u_curveOn == 0) return c;
  vec3 t = c * (255.0 / 256.0) + 0.5 / 256.0;
  return vec3(texture(u_curve, vec2(t.r, 0.5)).r, texture(u_curve, vec2(t.g, 0.5)).g, texture(u_curve, vec2(t.b, 0.5)).b);
}

vec3 adj(vec3 c, bool before, vec2 q) {
  return before ? c : clamp(curved(adjust(c, u_adjust[0], u_adjust[1], u_adjust[2])) * vignette(q, u_vignette), 0.0, 1.0);
}

// Clipping warning (J): a channel at 255 shows --danger, black in every channel --accent; the
// same rounding as the 8-bit save and the histogram's clippedHigh / clippedLow.
vec3 clipped(vec3 c) {
  if (max(c.r, max(c.g, c.b)) >= ${(254.5 / 255).toFixed(6)}) return vec3(1.0, ${(0x8a / 255).toFixed(4)}, ${(0x80 / 255).toFixed(4)});
  if (max(c.r, max(c.g, c.b)) < ${(0.5 / 255).toFixed(6)}) return vec3(${(0x8f / 255).toFixed(4)}, ${(0xb3 / 255).toFixed(4)}, 1.0);
  return c;
}

void main() {
  vec2 p = vec2(gl_FragCoord.x, u_height - gl_FragCoord.y);
  bool before = p.x < u_split;
  vec2 d = (p - u_place.yz) / u_place.x;
  vec2 s = (u_matrix * vec3(d, 1.0)).xy;
  vec4 tex = texture(u_image, s / u_source);
  vec2 q = u_mode == 0 ? (d - u_crop.xy) / u_crop.zw : d / u_box;
  // Adjusted unpremultiplied (as adjust.rs), then composited over the backdrop.
  vec3 a = adj(tex.rgb, before, q);
  if (u_clip == 1 && !before && tex.a >= 0.5) a = clipped(a);
  vec3 img = mix(backdrop(p), a, tex.a);
  vec3 fill = texture(u_fill, vec2(d.x / u_box.x, 1.0 - d.y / u_box.y)).rgb * 0.85;
  bool inBox = all(greaterThanEqual(d, vec2(0.0))) && all(lessThanEqual(d, u_box));
  bool inImage = all(greaterThanEqual(s, vec2(0.0))) && all(lessThanEqual(s, u_source));
  vec3 c = u_bg;
  if (inBox) {
    if (u_mode == 0) {
      if (inImage) {
        c = img;
        bool inCrop = all(greaterThanEqual(d, u_crop.xy)) && all(lessThanEqual(d, u_crop.xy + u_crop.zw));
        if (!inCrop) c *= 0.4;
      }
    } else {
      c = inImage ? img : u_mode == 2 ? adj(fill, before, q) : vec3(0.0);
    }
  }
  outColor = vec4(c, 1.0);
}
`;

/** Blur fill, step 1: the cover-scaled, straightened image into the small framebuffer. */
export const COVER_FRAG = `#version 300 es
precision highp float;
uniform sampler2D u_image;
uniform mat3 u_matrix;
uniform vec2 u_source;
uniform vec2 u_size;
out vec4 outColor;

void main() {
  vec2 p = vec2(gl_FragCoord.x, u_size.y - gl_FragCoord.y);
  vec2 s = (u_matrix * vec3(p, 1.0)).xy;
  outColor = vec4(texture(u_image, s / u_source).rgb, 1.0);
}
`;

/** Blur fill, steps 2-3: one separable Gaussian pass along u_step (a texel in uv). */
export const BLUR_FRAG = `#version 300 es
precision highp float;
uniform sampler2D u_src;
uniform vec2 u_size;
uniform vec2 u_step;
uniform int u_radius;
uniform float u_weights[65];
out vec4 outColor;

void main() {
  vec2 uv = gl_FragCoord.xy / u_size;
  vec3 acc = texture(u_src, uv).rgb * u_weights[0];
  for (int i = 1; i <= u_radius; i++) {
    vec2 o = u_step * float(i);
    acc += (texture(u_src, uv + o).rgb + texture(u_src, uv - o).rgb) * u_weights[i];
  }
  outColor = vec4(acc, 1.0);
}
`;
