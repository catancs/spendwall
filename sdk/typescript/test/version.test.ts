import { describe, expect, it } from "vitest";
import { COMPAT_WINDOW_MAJORS, parseMajor, isWithinCompatWindow } from "../src/version.js";

describe("parseMajor", () => {
  it("parses the leading major from a semver string", () => {
    expect(parseMajor("0.0.9")).toBe(0);
    expect(parseMajor("1.2.3")).toBe(1);
    expect(parseMajor("12.0.0")).toBe(12);
  });
  it("tolerates pre-release / build suffixes and a leading v", () => {
    expect(parseMajor("1.2.3-rc.1")).toBe(1);
    expect(parseMajor("2.0.0+build.5")).toBe(2);
    expect(parseMajor("v3.1.0")).toBe(3);
  });
  it("returns undefined for unparseable input", () => {
    expect(parseMajor("unknown")).toBeUndefined();
    expect(parseMajor("")).toBeUndefined();
  });
});

describe("isWithinCompatWindow", () => {
  it("accepts equal and in-window majors (symmetric)", () => {
    expect(isWithinCompatWindow("5.0.0", "5.0.0")).toBe(true);
    expect(isWithinCompatWindow("7.0.0", "5.0.0")).toBe(true); // boundary +2
    expect(isWithinCompatWindow("3.0.0", "5.0.0")).toBe(true); // boundary -2
  });
  it("rejects majors more than the window apart, either direction", () => {
    expect(isWithinCompatWindow("8.0.0", "5.0.0")).toBe(false);
    expect(isWithinCompatWindow("2.0.0", "5.0.0")).toBe(false);
  });
  it("never rejects when either side is unparseable (protocol check still guards)", () => {
    expect(isWithinCompatWindow("unknown", "5.0.0")).toBe(true);
    expect(isWithinCompatWindow("50.0.0", "unknown")).toBe(true);
  });
  it("the window constant is 2", () => {
    expect(COMPAT_WINDOW_MAJORS).toBe(2);
  });
});
