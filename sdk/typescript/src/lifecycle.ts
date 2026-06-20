/**
 * Daemon lifecycle contract: detect → health → reuse-else-spawn.
 *
 * Spawning is safe by construction: the daemon holds an exclusive flock on
 * its PID file and a second start exits 0 ("already running"), so N
 * concurrent `ensureDaemon` calls yield exactly one daemon.
 */

import { spawn } from "node:child_process";
import { accessSync, closeSync, constants, existsSync, openSync, statSync } from "node:fs";
import { request as httpRequest } from "node:http";
import { createRequire } from "node:module";
import { delimiter, dirname, join } from "node:path";
import { resolveDir, resolveSocketPath, WIN_PIPE_PATH } from "./discovery.js";
import { DaemonNotRunningError, DaemonSpawnError, SpendwallVersionMismatch } from "./errors.js";
import { isWithinCompatWindow } from "./version.js";

export interface EnsureDaemonOptions {
  /** Spawn the daemon if missing. Default: $SPENDWALL_AUTOSPAWN (on unless set to 0/false). */
  autoSpawn?: boolean;
  /** Max wait for a spawned daemon to become healthy. Default 5000 ms. */
  timeoutMs?: number;
  /** Socket override; defaults to discovery. */
  socketPath?: string;
}

export interface EnsureDaemonResult {
  /** True when this call spawned the daemon; false = reused a healthy one. */
  spawned: boolean;
  daemonVersion: string;
}

const POLL_INTERVAL_MS = 100;
const PROBE_TIMEOUT_MS = 1000;
const DEFAULT_ENSURE_TIMEOUT_MS = 5000;

export function envAutoSpawn(): boolean {
  // Default ON (zero-install). Opt out with SPENDWALL_AUTOSPAWN=0 | false.
  const v = process.env.SPENDWALL_AUTOSPAWN;
  return v !== "0" && v !== "false";
}

/** One GET over the UDS; resolves undefined instead of throwing. */
function probe(socketPath: string, path: string): Promise<unknown | undefined> {
  return new Promise((resolve) => {
    const req = httpRequest(
      { socketPath, method: "GET", path, timeout: PROBE_TIMEOUT_MS },
      (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (c: Buffer) => chunks.push(c));
        res.on("end", () => {
          if ((res.statusCode ?? 0) !== 200) return resolve(undefined);
          try {
            resolve(JSON.parse(Buffer.concat(chunks).toString("utf8")));
          } catch {
            resolve(undefined);
          }
        });
        res.on("error", () => resolve(undefined));
      },
    );
    req.on("error", () => resolve(undefined));
    req.on("timeout", () => req.destroy());
    req.end();
  });
}

interface About {
  daemon_version?: string;
  api_versions_supported?: string[];
  deprecation?: unknown;
}

/** Verify /v1/about: v1 supported, within the compat window; surface deprecation. */
async function checkAbout(socketPath: string): Promise<string> {
  const about = (await probe(socketPath, "/v1/about")) as About | undefined;
  const version = about?.daemon_version ?? "unknown";
  const supported = about?.api_versions_supported;
  if (supported !== undefined && !supported.includes("v1")) {
    throw new SpendwallVersionMismatch(version, "v1");
  }
  const sdkVersion = readSdkVersion();
  if (sdkVersion !== undefined && !isWithinCompatWindow(version, sdkVersion)) {
    throw new SpendwallVersionMismatch(version, sdkVersion);
  }
  if (about?.deprecation != null) {
    process.emitWarning(deprecationMessage(version, about.deprecation));
  }
  return version;
}

/**
 * Anchor for node module resolution: this module's own location. In ESM that is
 * `import.meta.url`; in the tsup CJS build `import.meta.url` is shimmed to
 * undefined, so fall back to a file:// URL built from `__filename`. Either way
 * createRequire() gets a valid base so bundled resolution works in both formats.
 */
const moduleAnchor: string =
  typeof import.meta !== "undefined" && import.meta.url
    ? import.meta.url
    : "file://" + __filename;

/**
 * Resolve a bundled binary ("spendwall-daemon" | "spendwall") from the installed
 * per-platform package @spendwall/<base>-<os>-<arch>, if present. Returns the
 * absolute path to the raw executable, or undefined when the bundle isn't
 * installed (unsupported platform / optional dep skipped) — callers fall through
 * to $PATH. `searchRoot` overrides where node module resolution starts (tests).
 */
export function resolveBundledBinary(
  name: "spendwall-daemon" | "spendwall",
  searchRoot?: string,
): string | undefined {
  const pkgBase = name === "spendwall-daemon" ? "daemon" : "cli";
  const pkg = `@spendwall/${pkgBase}-${process.platform}-${process.arch}`;
  try {
    const req = createRequire(searchRoot ? join(searchRoot, "noop.js") : moduleAnchor);
    const pkgJson = req.resolve(`${pkg}/package.json`);
    const candidate = join(dirname(pkgJson), binFileName(name));
    return isExecutableFile(candidate) ? candidate : undefined;
  } catch {
    return undefined;
  }
}

/** Windows executables carry a `.exe` suffix; POSIX binaries are bare. */
function binFileName(name: string): string {
  return process.platform === "win32" ? `${name}.exe` : name;
}

function isExecutableFile(p: string): boolean {
  try {
    if (!statSync(p).isFile()) return false;
    // X_OK is meaningless on Windows (no POSIX exec bit); presence of the file
    // is the check there.
    if (process.platform === "win32") return true;
    accessSync(p, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

let cachedSdkVersion: string | undefined | null = null; // null = not yet read

/** This SDK's own semver, read once from its package.json; undefined on failure. */
function readSdkVersion(): string | undefined {
  if (cachedSdkVersion !== null) return cachedSdkVersion;
  try {
    const req = createRequire(moduleAnchor);
    const pkg = req("../package.json") as { version?: unknown };
    cachedSdkVersion = typeof pkg.version === "string" ? pkg.version : undefined;
  } catch {
    cachedSdkVersion = undefined;
  }
  return cachedSdkVersion;
}

function deprecationMessage(version: string, deprecation: unknown): string {
  const detail =
    deprecation && typeof deprecation === "object" && "message" in deprecation
      ? String((deprecation as { message: unknown }).message)
      : String(deprecation);
  return `Spendwall daemon ${version} reports a deprecation notice: ${detail}`;
}

export function findDaemonBinary(): string {
  const env = process.env.SPENDWALL_DAEMON_BIN;
  if (env && env.length > 0) {
    if (!existsSync(env)) {
      throw new DaemonSpawnError(`SPENDWALL_DAEMON_BIN=${env} does not exist`);
    }
    return env;
  }
  const bundled = resolveBundledBinary("spendwall-daemon");
  if (bundled) return bundled;
  const daemonExe = binFileName("spendwall-daemon");
  for (const dir of (process.env.PATH ?? "").split(delimiter)) {
    if (dir.length === 0) continue;
    const candidate = join(dir, daemonExe);
    try {
      if (!statSync(candidate).isFile()) continue;
      // X_OK is meaningless on Windows; presence of the .exe is the check.
      if (process.platform !== "win32") accessSync(candidate, constants.X_OK);
      return candidate;
    } catch {
      continue; // missing, not a regular file, or not executable
    }
  }
  throw new DaemonSpawnError(
    "spendwall-daemon binary not found — set SPENDWALL_DAEMON_BIN, install the " +
      "bundled @spendwall/daemon-<platform> package, or put spendwall-daemon on PATH",
  );
}

function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

export async function ensureDaemon(opts: EnsureDaemonOptions = {}): Promise<EnsureDaemonResult> {
  const socketPath = opts.socketPath ?? resolveSocketPath();
  const timeoutMs = opts.timeoutMs ?? DEFAULT_ENSURE_TIMEOUT_MS;
  const autoSpawn = opts.autoSpawn ?? envAutoSpawn();

  if ((await probe(socketPath, "/v1/health")) !== undefined) {
    return { spawned: false, daemonVersion: await checkAbout(socketPath) };
  }
  if (!autoSpawn) throw new DaemonNotRunningError();

  const dir = resolveDir();
  // The daemon binds the named pipe on Windows, a UDS under $SPENDWALL_DIR
  // elsewhere — match resolveSocketPath()'s default so the guard doesn't reject
  // an otherwise-spawnable default endpoint.
  const boundSocket = process.platform === "win32" ? WIN_PIPE_PATH : join(dir, "spendwall.sock");
  if (socketPath !== boundSocket) {
    throw new DaemonSpawnError(
      `cannot auto-spawn for a custom socket path (${socketPath}) — the daemon binds ` +
        `$SPENDWALL_DIR/spendwall.sock (${boundSocket}); unset SPENDWALL_SOCKET or align SPENDWALL_DIR`,
    );
  }

  const bin = findDaemonBinary();
  const logPath = join(dir, "daemon.log");
  let logFd: number;
  try {
    logFd = openSync(logPath, "a");
  } catch (e) {
    throw new DaemonSpawnError(`cannot open ${logPath} for daemon logs`, { cause: e });
  }
  let child;
  try {
    child = spawn(bin, ["--config-dir", dir], {
      detached: true,
      stdio: ["ignore", logFd, logFd],
    });
  } finally {
    // uv_spawn dups stdio fds synchronously, so the child already holds its
    // own copy — close the parent's now to avoid leaking one fd per attempt.
    closeSync(logFd);
  }
  let spawnErr: Error | undefined;
  child.on("error", (e) => {
    spawnErr = e; // surfaced via the health timeout below
  });
  child.unref();

  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if ((await probe(socketPath, "/v1/health")) !== undefined) {
      return { spawned: true, daemonVersion: await checkAbout(socketPath) };
    }
    await sleep(POLL_INTERVAL_MS);
  }
  throw new DaemonSpawnError(
    `spendwall-daemon did not become healthy within ${timeoutMs}ms — check ${logPath}`,
    { cause: spawnErr },
  );
}
