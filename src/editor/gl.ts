// WebGL2 plumbing for the editor preview: programs, textures, the blur-fill framebuffers.
// Every compile/link/framebuffer failure throws GlError with the driver's info log.
import { BLUR_FRAG, COVER_FRAG, FULLSCREEN_VERT, PREVIEW_FRAG } from "./shaders";
import { gaussianWeights, toMat3, type Affine, type Layout } from "./previewLayout";
import type { Rect } from "./recipe";

export class GlError extends Error {}

type Uniforms = Record<string, WebGLUniformLocation | null>;

interface Program {
  prog: WebGLProgram;
  u: Uniforms;
}

function compile(gl: WebGL2RenderingContext, type: number, src: string, name: string): WebGLShader {
  const sh = gl.createShader(type);
  if (!sh) throw new GlError(`Couldn't create the ${name} shader.`);
  gl.shaderSource(sh, src);
  gl.compileShader(sh);
  if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS) && !gl.isContextLost()) {
    const log = gl.getShaderInfoLog(sh) ?? "";
    gl.deleteShader(sh);
    throw new GlError(`The ${name} shader didn't compile: ${log.trim()}`);
  }
  return sh;
}

function link(gl: WebGL2RenderingContext, frag: string, name: string, uniforms: string[]): Program {
  const vs = compile(gl, gl.VERTEX_SHADER, FULLSCREEN_VERT, "vertex");
  const fs = compile(gl, gl.FRAGMENT_SHADER, frag, name);
  const prog = gl.createProgram();
  if (!prog) throw new GlError(`Couldn't create the ${name} program.`);
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS) && !gl.isContextLost()) {
    const log = gl.getProgramInfoLog(prog) ?? "";
    gl.deleteProgram(prog);
    throw new GlError(`The ${name} program didn't link: ${log.trim()}`);
  }
  const u: Uniforms = {};
  for (const n of uniforms) u[n] = gl.getUniformLocation(prog, n);
  return { prog, u };
}

function makeTexture(gl: WebGL2RenderingContext): WebGLTexture {
  const t = gl.createTexture();
  if (!t) throw new GlError("Couldn't create a texture.");
  gl.bindTexture(gl.TEXTURE_2D, t);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  return t;
}

interface Target {
  tex: WebGLTexture;
  fbo: WebGLFramebuffer;
}

export interface Frame {
  /** Drawing buffer size, device pixels. */
  width: number;
  height: number;
  /** Display pixels → device pixels. */
  place: Layout;
  /** Display box (geometry output) size and display → source matrix. */
  box: [number, number];
  matrix: Affine;
  source: [number, number];
  mode: "crop" | "black" | "blur";
  /** Crop rect in display pixels (Crop mode). */
  crop: Rect;
  /** `adjustUniforms(recipe)`: three vec4s. */
  adjust: Float32Array;
  /** Before/after: left of this x (device px) the adjustments are off; -1 or omitted: off. */
  split?: number;
  /** Clipping warnings on the edited side. */
  clip?: boolean;
  /** The recipe's vignette (−1..1). */
  vignette?: number;
  /** `curveLut(recipe.curve)`, or null for unchanged curves (uploaded only when it changes). */
  curve?: Uint8Array | null;
  /** Transparent pixels over white (the saved file is JPEG/BMP) instead of a checkerboard. */
  flatten?: boolean;
  /** Checkerboard square, device pixels. */
  checker?: number;
  /** Blur mode: framebuffer size, cover matrix, σ in framebuffer pixels. */
  blur?: { size: [number, number]; matrix: Affine; sigma: number };
}

/** App background #0e0e0f. */
const BG: [number, number, number] = [14 / 255, 14 / 255, 15 / 255];

export class PreviewRenderer {
  private readonly gl: WebGL2RenderingContext;
  private readonly main: Program;
  private readonly cover: Program;
  private readonly blur: Program;
  private readonly vao: WebGLVertexArrayObject;
  private readonly image: WebGLTexture;
  /** 256×1 tone-curve lookup (unit 2). */
  private readonly curveTex: WebGLTexture;
  private curveData: Uint8Array | null = null;
  private readonly targets: [Target, Target];
  private hasImage = false;
  private imageGen = 0;
  private blurKey = "";
  private blurSize: [number, number] = [1, 1];

  constructor(gl: WebGL2RenderingContext) {
    this.gl = gl;
    this.main = link(gl, PREVIEW_FRAG, "preview", [
      "u_image", "u_fill", "u_matrix", "u_source", "u_box", "u_place", "u_height",
      "u_mode", "u_crop", "u_adjust", "u_bg", "u_flatten", "u_checker", "u_split", "u_clip", "u_vignette", "u_curve", "u_curveOn",
    ]);
    this.cover = link(gl, COVER_FRAG, "cover", ["u_image", "u_matrix", "u_source", "u_size"]);
    this.blur = link(gl, BLUR_FRAG, "blur", ["u_src", "u_size", "u_step", "u_radius", "u_weights"]);
    const vao = gl.createVertexArray();
    if (!vao) throw new GlError("Couldn't create a vertex array.");
    this.vao = vao;
    this.image = makeTexture(gl);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    this.curveTex = makeTexture(gl);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 256, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    this.targets = [this.makeTarget(), this.makeTarget()];
    this.resizeTargets(1, 1);
  }

  private makeTarget(): Target {
    const gl = this.gl;
    const tex = makeTexture(gl);
    const fbo = gl.createFramebuffer();
    if (!fbo) throw new GlError("Couldn't create a framebuffer.");
    return { tex, fbo };
  }

  private resizeTargets(w: number, h: number) {
    const gl = this.gl;
    for (const t of this.targets) {
      gl.bindTexture(gl.TEXTURE_2D, t.tex);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      gl.bindFramebuffer(gl.FRAMEBUFFER, t.fbo);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t.tex, 0);
      const status = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
      if (status !== gl.FRAMEBUFFER_COMPLETE && !gl.isContextLost()) {
        throw new GlError(`The blur framebuffer is incomplete (status 0x${status.toString(16)}).`);
      }
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    this.blurSize = [w, h];
  }

  /** Upload the preview once per source; mipmapped so the downscaled views don't alias. */
  setImage(img: TexImageSource & { width: number; height: number }) {
    const gl = this.gl;
    const max = gl.getParameter(gl.MAX_TEXTURE_SIZE) as number;
    if (img.width > max || img.height > max) {
      throw new GlError(`The preview (${img.width}×${img.height}) is larger than this GPU's ${max} px texture limit.`);
    }
    gl.bindTexture(gl.TEXTURE_2D, this.image);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
    gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    this.frameSize = null;
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, gl.RGBA, gl.UNSIGNED_BYTE, img);
    gl.generateMipmap(gl.TEXTURE_2D);
    this.hasImage = true;
    this.imageGen++;
    this.blurKey = "";
  }

  /**
   * Upload one video frame: no mipmaps (the stage shows a video at about its own size), and the
   * existing texture storage is reused while the frame size stays the same.
   */
  setFrame(video: HTMLVideoElement) {
    const gl = this.gl;
    const [w, h] = [video.videoWidth, video.videoHeight];
    const max = gl.getParameter(gl.MAX_TEXTURE_SIZE) as number;
    if (w > max || h > max) throw new GlError(`The video (${w}×${h}) is larger than this GPU's ${max} px texture limit.`);
    gl.bindTexture(gl.TEXTURE_2D, this.image);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
    gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
    if (this.frameSize && this.frameSize[0] === w && this.frameSize[1] === h) {
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, video);
    } else {
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, gl.RGBA, gl.UNSIGNED_BYTE, video);
      this.frameSize = [w, h];
    }
    this.hasImage = true;
    this.imageGen++;
  }

  /** Size of the video frames uploaded with `setFrame` (null: an image is uploaded). */
  private frameSize: [number, number] | null = null;

  get ready(): boolean {
    return this.hasImage;
  }

  /** The largest texture side this GPU takes. */
  get maxTextureSize(): number {
    return this.gl.getParameter(this.gl.MAX_TEXTURE_SIZE) as number;
  }

  render(f: Frame) {
    const gl = this.gl;
    gl.bindVertexArray(this.vao);
    if (!this.hasImage) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.viewport(0, 0, f.width, f.height);
      gl.clearColor(BG[0], BG[1], BG[2], 1);
      gl.clear(gl.COLOR_BUFFER_BIT);
      return;
    }
    if (f.mode === "blur" && f.blur) this.updateBlur(f.blur, f.source);

    const { prog, u } = this.main;
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, f.width, f.height);
    gl.useProgram(prog);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.image);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, this.targets[0].tex);
    gl.uniform1i(u.u_image, 0);
    gl.uniform1i(u.u_fill, 1);
    gl.activeTexture(gl.TEXTURE2);
    gl.bindTexture(gl.TEXTURE_2D, this.curveTex);
    if (f.curve && f.curve !== this.curveData) {
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 256, 1, gl.RGBA, gl.UNSIGNED_BYTE, f.curve);
      this.curveData = f.curve;
    }
    gl.uniform1i(u.u_curve, 2);
    gl.uniform1i(u.u_curveOn, f.curve ? 1 : 0);
    // The matrix refers to the full-res source; the texture spans it whatever its own size.
    gl.uniformMatrix3fv(u.u_matrix, false, toMat3(f.matrix));
    gl.uniform2f(u.u_source, f.source[0], f.source[1]);
    gl.uniform2f(u.u_box, f.box[0], f.box[1]);
    gl.uniform3f(u.u_place, f.place.scale, f.place.offsetX, f.place.offsetY);
    gl.uniform1f(u.u_height, f.height);
    gl.uniform1i(u.u_mode, f.mode === "crop" ? 0 : f.mode === "black" ? 1 : 2);
    gl.uniform4f(u.u_crop, f.crop.x, f.crop.y, f.crop.w, f.crop.h);
    gl.uniform4fv(u.u_adjust, f.adjust);
    gl.uniform1f(u.u_split, f.split ?? -1);
    gl.uniform1i(u.u_clip, f.clip ? 1 : 0);
    gl.uniform1f(u.u_vignette, f.vignette ?? 0);
    gl.uniform3f(u.u_bg, ...BG);
    gl.uniform1i(u.u_flatten, f.flatten ? 1 : 0);
    gl.uniform1f(u.u_checker, Math.max(1, f.checker ?? 8));
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  /** Cover pass into target 0, Gaussian H into 1, V back into 0 — only when the inputs change. */
  private updateBlur(b: NonNullable<Frame["blur"]>, source: [number, number]) {
    const key = `${this.imageGen}|${source.join("x")}|${b.size.join("x")}|${b.matrix.join(",")}|${b.sigma}`;
    if (key === this.blurKey) return;
    const gl = this.gl;
    const [w, h] = b.size;
    if (w !== this.blurSize[0] || h !== this.blurSize[1]) this.resizeTargets(w, h);
    gl.viewport(0, 0, w, h);

    gl.useProgram(this.cover.prog);
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.targets[0].fbo);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.image);
    gl.uniform1i(this.cover.u.u_image, 0);
    gl.uniformMatrix3fv(this.cover.u.u_matrix, false, toMat3(b.matrix));
    gl.uniform2f(this.cover.u.u_source, source[0], source[1]);
    gl.uniform2f(this.cover.u.u_size, w, h);
    gl.drawArrays(gl.TRIANGLES, 0, 3);

    const weights = gaussianWeights(b.sigma);
    const padded = new Float32Array(65);
    padded.set(weights);
    gl.useProgram(this.blur.prog);
    gl.uniform1i(this.blur.u.u_src, 0);
    gl.uniform2f(this.blur.u.u_size, w, h);
    gl.uniform1i(this.blur.u.u_radius, weights.length - 1);
    gl.uniform1fv(this.blur.u.u_weights, padded);
    const passes: [Target, Target, [number, number]][] = [
      [this.targets[0], this.targets[1], [1 / w, 0]],
      [this.targets[1], this.targets[0], [0, 1 / h]],
    ];
    for (const [from, to, step] of passes) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, to.fbo);
      gl.bindTexture(gl.TEXTURE_2D, from.tex);
      gl.uniform2f(this.blur.u.u_step, step[0], step[1]);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    this.blurKey = key;
  }

  dispose() {
    const gl = this.gl;
    if (gl.isContextLost()) return;
    gl.deleteTexture(this.image);
    gl.deleteTexture(this.curveTex);
    for (const t of this.targets) {
      gl.deleteTexture(t.tex);
      gl.deleteFramebuffer(t.fbo);
    }
    gl.deleteProgram(this.main.prog);
    gl.deleteProgram(this.cover.prog);
    gl.deleteProgram(this.blur.prog);
    gl.deleteVertexArray(this.vao);
  }
}
