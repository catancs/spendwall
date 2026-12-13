import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  ensureDaemon,
  envAutoSpawn,
  resolveBundledBinary,
} from "../src/lifecycle.js";
import { SpendwallClient } from "../src/client.js";
import {
  DaemonNotRunningError,
  DaemonSpawnError,
  SpendwallVersionMismatch,
} from "../src/errors.js";
import { startFakeUds, type FakeUds } from "./_uds_server.js";

const ENV_KEYS = [
  "SPENDWALL_DIR",
  "SPENDWALL_SOCKET",
  "SPENDWALL_TOKEN",
  "SPENDWALL_AUTOSPAWN",
  "SPENDWALL_DAEMON_BIN",
  "FAKE_DAEMON_DELAY_MS",
  "FAKE_DAEMON_NEVER_BIND",
  "FAKE_DAEMON_API_VERSIONS",
  "FAKE_DAEMON_VERSION",
] as const;
let saved: Record<string, string | undefined>;
let swDir: string;

beforeEach(() => {
  saved = Object.fromEntries(ENV_KEYS.map((k) => [k, process.env[k]]));
  for (const k of ENV_KEYS) delete process.env[k];
  swDir = mkdtempSync(join(tmpdir(), "sw-lc-"));
  process.env.SPENDWALL_DIR = swDir;
});

afterEach(() => {
  for (const k of ENV_KEYS) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  rmSync(swDir, { recursive: true, force: true });
});

/**
 * Fake spendwall-daemon: binds <config-dir>/spendwall.sock and serves
 * /v1/health, /v1/about, /v1/policy/check. Mimics the real daemon's flock
 * attach semantics: if the socket is already bound, exit 0. Self-reaps
 * after 30s so failed tests cannot leak processes.
 */
const FAKE_DAEMON = `#!/usr/bin/env node
const http = require("node:http");
const path = require("node:path");
const fs = require("node:fs");
const dir = process.argv[process.argv.indexOf("--config-dir") + 1];
const sock = path.join(dir, "spendwall.sock");
fs.appendFileSync(path.join(dir, "spawn.count"), "x"); // one byte per process start
const delayMs = Number(process.env.FAKE_DAEMON_DELAY_MS || "0");
const apiVersions = JSON.parse(process.env.FAKE_DAEMON_API_VERSIONS || '["v1"]');
const daemonVersion = process.env.FAKE_DAEMON_VERSION || "1.0.0";
setTimeout(() => process.exit(0), 30000);
if (process.env.FAKE_DAEMON_NEVER_BIND === "1") {
  // hang without ever serving — exercises the health-timeout path
} else {
  setTimeout(() => {
    if (fs.existsSync(sock)) process.exit(0); // attach
    const server = http.createServer((req, res) => {
      res.setHeader("content-type", "application/json");
      if (req.url === "/v1/health") return res.end(JSON.stringify({ status: "ok" }));
      if (req.url === "/v1/about")
        return res.end(JSON.stringify({ daemon_version: daemonVersion, api_versions_supported: apiVersions }));
      if (req.url === "/v1/policy/check")
        return res.end(JSON.stringify({ decision: "allowed", alert_caps: [] }));
      res.statusCode = 404;
      res.end("{}");
    });
    server.on("error", () => process.exit(0)); // EADDRINUSE → attach
    server.listen(sock);
  }, delayMs);
}
`;

function writeFakeDaemon(): string {
  const bin = join(swDir, "fake-spendwall-daemon");
  writeFileSync(bin, FAKE_DAEMON);
  chmodSync(bin, 0o755);
  process.env.SPENDWALL_DAEMON_BIN = bin;
  return bin;
}

describe("ensureDaemon", () => {
  it("reuses a healthy daemon (spawned=false)", async () => {
    const fake: FakeUds = startFakeUds(join(swDir, "spendwall.sock"), [
      { status: 200, body: JSON.stringify({ status: "ok" }) },
      {
        status: 200,
        body: JSON.stringify({
          daemon_version: "1.2.3",
          api_versions_supported: ["v1"],
        }),
      },
    ]);
    try {
      const r = await ensureDaemon();
      expect(r.spawned).toBe(false);
      expect(r.daemonVersion).toBe("1.2.3");
    } finally {
      await fake.close();
    }
  });

  it("throws DaemonNotRunningError when down and autoSpawn off", async () => {
    // Auto-spawn defaults ON; this test exercises the explicit opt-out path.
    process.env.SPENDWALL_AUTOSPAWN = "0";
    await expect(ensureDaemon()).rejects.toBeInstanceOf(DaemonNotRunningError);
  });

  it("spawns the daemon when autoSpawn is on (spawned=true)", async () => {
    writeFakeDaemon();
    const r = await ensureDaemon({ autoSpawn: true });
    expect(r.spawned).toBe(true);
    expect(r.daemonVersion).toBe("1.0.0");
  });

  it("respects SPENDWALL_AUTOSPAWN=1", async () => {
    writeFakeDaemon();
    process.env.SPENDWALL_AUTOSPAWN = "1";
    const r = await ensureDaemon();
    expect(r.spawned).toBe(true);
  });

  it("keeps polling through a slow daemon boot", async () => {
    writeFakeDaemon();
    process.env.FAKE_DAEMON_DELAY_MS = "300";
    const r = await ensureDaemon({ autoSpawn: true });
    expect(r.spawned).toBe(true);
  });

  it("times out with a daemon.log pointer when the daemon never serves", async () => {
    writeFakeDaemon();
    process.env.FAKE_DAEMON_NEVER_BIND = "1";
    await expect(
      ensureDaemon({ autoSpawn: true, timeoutMs: 800 }),
    ).rejects.toThrow(/daemon\.log/);
  });

  it("fails fast when SPENDWALL_DAEMON_BIN does not exist", async () => {
    process.env.SPENDWALL_DAEMON_BIN = join(swDir, "nope");
    await expect(ensureDaemon({ autoSpawn: true })).rejects.toBeInstanceOf(
      DaemonSpawnError,
    );
  });

  // findDaemonBinary checks SPENDWALL_DAEMON_BIN, then the bundled
  // @spendwall/daemon-<platform> optional dependency, then PATH. Where `npm ci`
  // installed that bundle, the daemon is legitimately found (and a real one
  // would be spawned), so this case only holds without it.
  it.skipIf(resolveBundledBinary("spendwall-daemon") !== undefined)(
    "fails fast when the binary is on neither env, bundle nor PATH",
    async () => {
      const savedPath = process.env.PATH;
      process.env.PATH = swDir; // exists, but holds no spendwall-daemon
      try {
        await expect(ensureDaemon({ autoSpawn: true })).rejects.toBeInstanceOf(
          DaemonSpawnError,
        );
      } finally {
        process.env.PATH = savedPath;
      }
    },
  );

  it("is safe under concurrent ensure calls (daemon attach semantics)", async () => {
    writeFakeDaemon();
    const results = await Promise.all(
      Array.from({ length: 4 }, () => ensureDaemon({ autoSpawn: true })),
    );
    expect(results.every((r) => r.daemonVersion === "1.0.0")).toBe(true);
    expect(results.some((r) => r.spawned)).toBe(true);
  });

  it("raises SpendwallVersionMismatch when v1 is not supported", async () => {
    writeFakeDaemon();
    process.env.FAKE_DAEMON_API_VERSIONS = '["v2"]';
    await expect(ensureDaemon({ autoSpawn: true })).rejects.toBeInstanceOf(
      SpendwallVersionMismatch,
    );
  });

  it("refuses to auto-spawn for a custom socket path (and does not spawn)", async () => {
    writeFakeDaemon(); // a working binary exists — the guard must fire first
    process.env.SPENDWALL_SOCKET = join(swDir, "elsewhere", "x.sock");
    const err = await ensureDaemon({ autoSpawn: true }).then(
      () => undefined,
      (e: unknown) => e,
    );
    expect(err).toBeInstanceOf(DaemonSpawnError);
    expect((err as Error).message).toMatch(/custom socket path/);
    expect((err as Error).message).toMatch(/SPENDWALL_SOCKET/);
    // The fake daemon writes spawn.count on every start — it must not exist.
    expect(existsSync(join(swDir, "spawn.count"))).toBe(false);
  });

  it("rejects a daemon more than 2 majors away (compat window)", async () => {
    const fake: FakeUds = startFakeUds(join(swDir, "spendwall.sock"), [
      { status: 200, body: JSON.stringify({ status: "ok" }) },
      {
        status: 200,
        body: JSON.stringify({
          daemon_version: "50.0.0",
          api_versions_supported: ["v1"],
        }),
      },
    ]);
    try {
      await expect(ensureDaemon()).rejects.toBeInstanceOf(
        SpendwallVersionMismatch,
      );
    } finally {
      await fake.close();
    }
  });

  it("does not reject when the daemon version is unparseable", async () => {
    const fake: FakeUds = startFakeUds(join(swDir, "spendwall.sock"), [
      { status: 200, body: JSON.stringify({ status: "ok" }) },
      { status: 200, body: JSON.stringify({ api_versions_supported: ["v1"] }) },
    ]);
    try {
      const r = await ensureDaemon();
      expect(r.daemonVersion).toBe("unknown");
    } finally {
      await fake.close();
    }
  });

  it("surfaces a non-null daemon deprecation notice as a warning", async () => {
    const spy = vi.spyOn(process, "emitWarning").mockImplementation(() => {});
    const fake: FakeUds = startFakeUds(join(swDir, "spendwall.sock"), [
      { status: 200, body: JSON.stringify({ status: "ok" }) },
      {
        status: 200,
        body: JSON.stringify({
          daemon_version: "1.0.0",
          api_versions_supported: ["v1"],
          deprecation: { message: "upgrade soon" },
        }),
      },
    ]);
    try {
      const r = await ensureDaemon();
      expect(r.daemonVersion).toBe("1.0.0");
      const messages = spy.mock.calls.map((c) => String(c[0]));
      expect(messages.some((m) => m.includes("upgrade soon"))).toBe(true);
    } finally {
      await fake.close();
      spy.mockRestore();
    }
  });
});

describe("SpendwallClient lazy autoSpawn", () => {
  it("spawns on first connection failure and retries the request", async () => {
    writeFakeDaemon();
    const client = new SpendwallClient({
      socketPath: join(swDir, "spendwall.sock"),
      bearer: "swk_test",
      autoSpawn: true,
      failOpen: false,
    });
    const d = await client.policyCheck({
      agentId: "a",
      provider: "openai",
      model: "gpt-4o",
      estimatedCostCents: 1,
    });
    expect(d.decision).toBe("allowed");
    expect(existsSync(join(swDir, "spendwall.sock"))).toBe(true);
  });

  it("shares one ensure across concurrent in-flight connection failures", async () => {
    writeFakeDaemon();
    const client = new SpendwallClient({
      socketPath: join(swDir, "spendwall.sock"),
      bearer: "swk_test",
      autoSpawn: true,
      failOpen: false,
    });
    const args = {
      agentId: "a",
      provider: "openai",
      model: "gpt-4o",
      estimatedCostCents: 1,
    };
    // Both start before the daemon exists; both must fail over to the same
    // ensure and then retry — neither may surface a raw ECONNREFUSED/ENOENT.
    const [d1, d2] = await Promise.all([
      client.policyCheck(args),
      client.policyCheck(args),
    ]);
    expect(d1.decision).toBe("allowed");
    expect(d2.decision).toBe("allowed");
    // Exactly one daemon process was spawned for the two failures.
    expect(readFileSync(join(swDir, "spawn.count"), "utf8")).toBe("x");
  });

  it("fails open with a warning when auto-spawn itself is broken", async () => {
    process.env.SPENDWALL_DAEMON_BIN = join(swDir, "no-such-daemon");
    const spy = vi.spyOn(process, "emitWarning").mockImplementation(() => {});
    try {
      const client = new SpendwallClient({
        socketPath: join(swDir, "spendwall.sock"),
        bearer: "swk_test",
        autoSpawn: true,
        failOpen: true,
      });
      const d = await client.policyCheck({
        agentId: "a",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
      });
      expect(d.decision).toBe("allowed"); // fail-open held, no throw
      const messages = spy.mock.calls.map((c) => String(c[0]));
      expect(
        messages.some(
          (m) => m.includes("failing open") && m.includes("does not exist"),
        ),
      ).toBe(true);
    } finally {
      spy.mockRestore();
    }
  });

  it("surfaces DaemonNotRunningError in strict mode without autoSpawn", async () => {
    const client = new SpendwallClient({
      socketPath: join(swDir, "spendwall.sock"),
      bearer: "swk_test",
      failOpen: false,
      autoSpawn: false, // auto-spawn defaults ON; this test pins the opt-out path
    });
    await expect(
      client.policyCheck({
        agentId: "a",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
      }),
    ).rejects.toBeInstanceOf(DaemonNotRunningError);
  });
});

function fakeBundle(): { root: string; binPath: string } {
  // realpathSync collapses macOS's /var -> /private/var symlink so the path we
  // assert on matches what require.resolve (which realpaths) returns.
  const root = realpathSync(mkdtempSync(join(tmpdir(), "sw-bundle-")));
  const pkgName = `daemon-${process.platform}-${process.arch}`;
  const pkgDir = join(root, "node_modules", "@spendwall", pkgName);
  mkdirSync(pkgDir, { recursive: true });
  writeFileSync(
    join(pkgDir, "package.json"),
    JSON.stringify({ name: `@spendwall/${pkgName}`, version: "0.0.9" }),
  );
  const binPath = join(pkgDir, "spendwall-daemon");
  writeFileSync(binPath, "#!/bin/sh\necho ok\n");
  chmodSync(binPath, 0o755);
  return { root, binPath };
}

const _bundleCleanups: string[] = [];
afterEach(() => {
  for (const d of _bundleCleanups.splice(0))
    rmSync(d, { recursive: true, force: true });
});

describe("resolveBundledBinary", () => {
  it("returns the bundled binary path when present and executable", () => {
    const { root, binPath } = fakeBundle();
    _bundleCleanups.push(root);
    expect(resolveBundledBinary("spendwall-daemon", root)).toBe(binPath);
  });
  it("returns undefined when the bundle is absent", () => {
    const root = mkdtempSync(join(tmpdir(), "sw-empty-"));
    _bundleCleanups.push(root);
    expect(resolveBundledBinary("spendwall-daemon", root)).toBeUndefined();
  });
});

describe("envAutoSpawn default-on", () => {
  const orig = process.env.SPENDWALL_AUTOSPAWN;
  afterEach(() => {
    if (orig === undefined) delete process.env.SPENDWALL_AUTOSPAWN;
    else process.env.SPENDWALL_AUTOSPAWN = orig;
  });
  it("defaults to true when unset", () => {
    delete process.env.SPENDWALL_AUTOSPAWN;
    expect(envAutoSpawn()).toBe(true);
  });
  it("is false for 0/false", () => {
    process.env.SPENDWALL_AUTOSPAWN = "0";
    expect(envAutoSpawn()).toBe(false);
    process.env.SPENDWALL_AUTOSPAWN = "false";
    expect(envAutoSpawn()).toBe(false);
  });
  it("is true for 1/true", () => {
    process.env.SPENDWALL_AUTOSPAWN = "1";
    expect(envAutoSpawn()).toBe(true);
  });
});
