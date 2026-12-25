import { describe, expect, it } from "vitest";
import { editorPreviewUrl, fileUrl, frameUrl, hoverStripUrl, previewUrl, sharpThumbUrl, soundUrl, thumbUrl, wantsSharpThumb } from "./mediaUrl";

describe("mediaUrl", () => {
  it("encodes special and non-ASCII paths", () => {
    expect(fileUrl("C:\\Ferie 2026 #2\\æøå 100%.jpg")).toBe(
      "http://media.localhost/file/C%3A%5CFerie%202026%20%232%5C%C3%A6%C3%B8%C3%A5%20100%25.jpg?c=2",
    );
  });
  it("fileUrl appends a version only when given", () => {
    expect(fileUrl("C:\\a.jpg", 7)).toBe("http://media.localhost/file/C%3A%5Ca.jpg?c=2&v=7");
  });
  it("thumbUrl appends a cache-busting version only when given", () => {
    expect(thumbUrl("C:\\a.jpg")).toBe("http://media.localhost/thumb/C%3A%5Ca.jpg");
    expect(thumbUrl("C:\\a.jpg", 123)).toBe("http://media.localhost/thumb/C%3A%5Ca.jpg?v=123");
    expect(thumbUrl("C:\\a.jpg", 0)).toBe("http://media.localhost/thumb/C%3A%5Ca.jpg?v=0");
  });
  it("thumbUrl with a size names the file version and render version", () => {
    expect(thumbUrl("C:\\a.jpg", 123, 456)).toBe("http://media.localhost/thumb/C%3A%5Ca.jpg?v=123-456-r5");
    expect(thumbUrl("C:\\a.jpg", -5, 0)).toBe("http://media.localhost/thumb/C%3A%5Ca.jpg?v=-5-0-r5");
  });
  it("sharp thumbnails name the version and the edge; only large tiles want them", () => {
    expect(sharpThumbUrl("C:\\a.jpg", 123, 456)).toBe("http://media.localhost/thumb/C%3A%5Ca.jpg?v=123-456-r5&e=1024");
    expect(wantsSharpThumb(330, 1.5)).toBe(true);
    expect(wantsSharpThumb(320, 1)).toBe(false);
    expect(wantsSharpThumb(480, 1)).toBe(false);
    expect(wantsSharpThumb(300, 0)).toBe(false);
  });
  it("previewUrl carries the edge", () => {
    expect(previewUrl("C:\\a.jpg", 2048)).toBe("http://media.localhost/preview/C%3A%5Ca.jpg?edge=2048");
  });
  it("previewUrl appends a cache-busting version only when given", () => {
    expect(previewUrl("C:\\a.jpg", 2560, 42)).toBe("http://media.localhost/preview/C%3A%5Ca.jpg?edge=2560&v=42");
    expect(previewUrl("C:\\a.jpg", 2560, 0)).toBe("http://media.localhost/preview/C%3A%5Ca.jpg?edge=2560&v=0");
  });
  it("editorPreviewUrl asks for alpha and sRGB (the viewer's previewUrl does not)", () => {
    expect(editorPreviewUrl("C:\\a.jpg", 2560, 42)).toBe("http://media.localhost/preview/C%3A%5Ca.jpg?edge=2560&v=42&a=1&cm=1");
  });
  it("soundUrl carries the stream and an optional version", () => {
    expect(soundUrl("C:\\a.mkv", 2)).toBe("http://media.localhost/sound/C%3A%5Ca.mkv?s=2");
    expect(soundUrl("C:\\a.mkv", 2, 9)).toBe("http://media.localhost/sound/C%3A%5Ca.mkv?s=2&v=9");
    // A lossless track, played as the WAV Rust makes on request.
    expect(soundUrl("C:\\a.mkv", 2, 9, true)).toBe("http://media.localhost/sound/C%3A%5Ca.mkv?s=2&v=9&w=1");
    expect(soundUrl("C:\\a.mkv", 2, undefined, true)).toBe("http://media.localhost/sound/C%3A%5Ca.mkv?s=2&w=1");
  });
  it("frameUrl carries the time and the render version", () => {
    expect(frameUrl("C:\\a.mkv", 84)).toBe("http://media.localhost/frame/C%3A%5Ca.mkv?t=84&r=2");
  });
  it("hover strips name the file version and the strip version", () => {
    expect(hoverStripUrl("C:\\v\\a b.mp4", 123, 456)).toBe("http://media.localhost/hover/C%3A%5Cv%5Ca%20b.mp4?v=123-456-s1");
  });
});
