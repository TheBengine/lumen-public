import { describe, expect, it } from "vitest";
import { imageSrc } from "./imageSource";

describe("imageSrc", () => {
  const e = { path: "C:\\Ferie\\a.heic", modifiedMs: 1700 };
  it("always carries the file's version, so a changed file is not shown from the cache", () => {
    expect(imageSrc(e, 2560)).toBe("http://media.localhost/view/C%3A%5CFerie%5Ca.heic?edge=2560&v=1700");
    expect(imageSrc({ ...e, modifiedMs: 1800 }, 2560)).not.toBe(imageSrc(e, 2560));
  });
  it("asks for full resolution and makes retries new requests", () => {
    expect(imageSrc(e, 2560, true)).toBe("http://media.localhost/view/C%3A%5CFerie%5Ca.heic?edge=2560&v=1700&full=1");
    expect(imageSrc(e, 2560, false, 1)).toBe("http://media.localhost/view/C%3A%5CFerie%5Ca.heic?edge=2560&v=1700&r=1");
  });
  it("names a TIFF page after the first", () => {
    expect(imageSrc(e, 2560, false, 0, 2)).toBe("http://media.localhost/view/C%3A%5CFerie%5Ca.heic?edge=2560&v=1700&page=2");
    expect(imageSrc(e, 2560, false, 0, 0)).toBe(imageSrc(e, 2560));
  });
  it("uses the same route whatever the extension says (Rust reads the content)", () => {
    expect(imageSrc({ path: "C:\\IMG_1.jpg", modifiedMs: 1 }, 100)).toContain("/view/");
  });
});
