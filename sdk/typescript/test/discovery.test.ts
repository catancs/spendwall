import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  parseBearerToken,
  resolveDir,
  resolveSocketPath,
  resolveToken,
} from "../src/discovery.js";

const ENV_KEYS = ["SPENDWALL_DIR", "SPENDWALL_SOCKET", "SPENDWALL_TOKEN"] as const;
let saved: Record<string, string | undefined>;
let dir: string;

beforeEach(() => {
  saved = Object.fromEntries(ENV_KEYS.map((k) => [k, process.env[k]]));
  for (const k of ENV_KEYS) delete process.env[k];
  dir = mkdtempSync(join(tmpdir(), "sw-disc-"));
});

afterEach(() => {
  for (const k of ENV_KEYS) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  rmSync(dir, { recursive: true, force: true });
});

const AUTH_TOML = `# Spendwall auth — machine-managed, do not edit
[bearer]
tokens = ["swk_file_token"]

[session]
secret = "aabb"
`;

describe("resolveDir", () => {
  it("prefers SPENDWALL_DIR", () => {
    process.env.SPENDWALL_DIR = dir;
    expect(resolveDir()).toBe(dir);
  });
  it("falls back to ~/.spendwall", () => {
    expect(resolveDir().endsWith("/.spendwall")).toBe(true);
  });
});

describe("resolveSocketPath", () => {
  it("prefers SPENDWALL_SOCKET", () => {
    process.env.SPENDWALL_SOCKET = "/x/y.sock";
    expect(resolveSocketPath()).toBe("/x/y.sock");
  });
  it("derives from SPENDWALL_DIR", () => {
    process.env.SPENDWALL_DIR = dir;
    expect(resolveSocketPath()).toBe(join(dir, "spendwall.sock"));
  });
});

describe("resolveToken", () => {
  it("prefers SPENDWALL_TOKEN over auth.toml", () => {
    process.env.SPENDWALL_DIR = dir;
    writeFileSync(join(dir, "auth.toml"), AUTH_TOML);
    process.env.SPENDWALL_TOKEN = "swk_env";
    expect(resolveToken()).toBe("swk_env");
  });
  it("reads the first bearer token from auth.toml", () => {
    process.env.SPENDWALL_DIR = dir;
    writeFileSync(join(dir, "auth.toml"), AUTH_TOML);
    expect(resolveToken()).toBe("swk_file_token");
  });
  it("returns undefined when auth.toml is missing", () => {
    process.env.SPENDWALL_DIR = dir;
    expect(resolveToken()).toBeUndefined();
  });
});

describe("parseBearerToken", () => {
  it("ignores comments and other sections", () => {
    expect(parseBearerToken(AUTH_TOML)).toBe("swk_file_token");
  });
  it("returns undefined for an empty tokens array", () => {
    expect(parseBearerToken("[bearer]\ntokens = []\n")).toBeUndefined();
  });
  it("returns undefined when [bearer] is absent", () => {
    expect(parseBearerToken('[session]\nsecret = "x"\n')).toBeUndefined();
  });
  it("returns undefined on garbage input", () => {
    expect(parseBearerToken("not toml at all }{")).toBeUndefined();
  });
  it("picks the first of multiple tokens", () => {
    expect(parseBearerToken('[bearer]\ntokens = ["swk_a", "swk_b"]\n')).toBe("swk_a");
  });
});
