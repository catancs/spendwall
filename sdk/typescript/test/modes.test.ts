import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { resolveMode } from "../src/modes.js";

describe("resolveMode", () => {
  let saved: string | undefined;
  beforeEach(() => {
    saved = process.env.SPENDWALL_MODE;
    delete process.env.SPENDWALL_MODE;
  });
  afterEach(() => {
    if (saved === undefined) delete process.env.SPENDWALL_MODE;
    else process.env.SPENDWALL_MODE = saved;
  });

  it("defaults to observe", () => {
    expect(resolveMode()).toBe("observe");
  });

  it("env var wins over default", () => {
    process.env.SPENDWALL_MODE = "enforce";
    expect(resolveMode()).toBe("enforce");
  });

  it("configured wins over env", () => {
    process.env.SPENDWALL_MODE = "observe";
    expect(resolveMode(undefined, "advisory")).toBe("advisory");
  });

  it("per-call wins over configured (and env)", () => {
    process.env.SPENDWALL_MODE = "observe";
    expect(resolveMode("enforce", "advisory")).toBe("enforce");
  });

  it("ignores empty string per-call (falls through)", () => {
    expect(resolveMode("", "advisory")).toBe("advisory");
  });

  it("rejects unknown per-call mode", () => {
    expect(() => resolveMode("block")).toThrow(/invalid spendwall mode/);
  });

  it("rejects unknown env mode", () => {
    process.env.SPENDWALL_MODE = "panic";
    expect(() => resolveMode()).toThrow(/invalid spendwall mode/);
  });
});
