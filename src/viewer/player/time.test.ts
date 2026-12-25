import { describe, expect, it } from "vitest";
import { jumpLabel, parseGoTo, positionLabel, previewStep } from "./time";

describe("parseGoTo", () => {
  const d = 2 * 3600;
  it("reads h:mm:ss, m:ss and plain seconds", () => {
    expect(parseGoTo("1:23:45", d)).toBe(5025);
    expect(parseGoTo("83:45", d)).toBe(5025);
    expect(parseGoTo("4500", d)).toBe(4500);
    expect(parseGoTo(" 0:05 ", d)).toBe(5);
  });
  it("reads a percentage of the duration", () => {
    expect(parseGoTo("50%", d)).toBe(3600);
    expect(parseGoTo("12.5 %", 80)).toBe(10);
    expect(parseGoTo("50%", NaN)).toBeNull();
    expect(parseGoTo("150%", d)).toBeNull();
  });
  it("takes decimals in the last part", () => {
    expect(parseGoTo("1:02.5", d)).toBe(62.5);
    expect(parseGoTo("1:02,5", d)).toBe(62.5);
  });
  it("refuses nonsense and times past the end", () => {
    expect(parseGoTo("", d)).toBeNull();
    expect(parseGoTo("abc", d)).toBeNull();
    expect(parseGoTo("1:75", d)).toBeNull();
    expect(parseGoTo("1:2:3:4", d)).toBeNull();
    expect(parseGoTo("1.5:00", d)).toBeNull();
    expect(parseGoTo("3:00:00", d)).toBeNull();
  });
  it("accepts any time while the duration is unknown", () => {
    expect(parseGoTo("3:00:00", NaN)).toBe(10800);
  });
});

describe("jump and position labels", () => {
  it("words relative jumps", () => {
    expect(jumpLabel(5)).toBe("+5 s");
    expect(jumpLabel(-30)).toBe("−30 s");
    expect(jumpLabel(90)).toBe("+1:30");
  });
  it("words positions", () => {
    expect(positionLabel(4984)).toBe("1:23:04");
    expect(positionLabel(0)).toBe("0:00");
  });
});

describe("previewStep", () => {
  it("is 2 s for short videos and about 200 frames over a long one", () => {
    expect(previewStep(60)).toBe(2);
    expect(previewStep(400)).toBe(2);
    expect(previewStep(2 * 3600)).toBe(36);
    expect(previewStep(NaN)).toBe(2);
    expect(previewStep(0)).toBe(2);
  });
});
