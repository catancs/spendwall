/**
 * Zero-config discovery of the Spendwall daemon's socket and bearer token.
 *
 * Resolution order (mirrors the Python SDK and the daemon CLI):
 *   dir:    $SPENDWALL_DIR    → ~/.spendwall
 *   socket: $SPENDWALL_SOCKET → <dir>/spendwall.sock
 *   token:  $SPENDWALL_TOKEN  → first `[bearer] tokens` entry of <dir>/auth.toml
 *
 * `auth.toml` is machine-written by `spendwall init` with a fixed shape, so
 * `parseBearerToken` is a targeted parser for exactly that shape — not a
 * general TOML parser (deliberate: keeps the SDK dependency-free).
 */

import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

export function resolveDir(): string {
  const env = process.env.SPENDWALL_DIR;
  if (env && env.length > 0) return env;
  return join(homedir(), ".spendwall");
}

export function resolveSocketPath(): string {
  const env = process.env.SPENDWALL_SOCKET;
  if (env && env.length > 0) return env;
  return join(resolveDir(), "spendwall.sock");
}

/** Targeted parser: the first string in `[bearer] tokens = [...]`, else undefined. */
export function parseBearerToken(text: string): string | undefined {
  let inBearer = false;
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line.length === 0 || line.startsWith("#")) continue;
    if (line.startsWith("[")) {
      inBearer = line === "[bearer]";
      continue;
    }
    if (!inBearer) continue;
    const m = /^tokens\s*=\s*\[\s*"([^"]+)"/.exec(line);
    if (m) return m[1];
  }
  return undefined;
}

/** Read + parse an auth.toml; any I/O or parse failure resolves to undefined —
 * a config file must never crash client construction. */
export function readAuthTomlToken(path: string): string | undefined {
  try {
    return parseBearerToken(readFileSync(path, "utf8"));
  } catch {
    return undefined;
  }
}

export function resolveToken(): string | undefined {
  const env = process.env.SPENDWALL_TOKEN;
  if (env && env.length > 0) return env;
  return readAuthTomlToken(join(resolveDir(), "auth.toml"));
}

let warnedNoToken = false;

/** Emit the "no token" warning once per process. Debug aid; never throws. */
export function warnNoTokenOnce(): void {
  if (warnedNoToken) return;
  warnedNoToken = true;
  process.emitWarning(
    "no Spendwall token found (set SPENDWALL_TOKEN or run `spendwall init`); calls will be unauthenticated",
    "SpendwallWarning",
  );
}
