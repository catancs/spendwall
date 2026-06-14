import { describe, it, expect } from "vitest";
import { dirname } from "node:path";

import { SpendwallClient } from "../src/client.js";
import { ApprovalRequiredError, BlockedError } from "../src/errors.js";
import { makeSocketPath, startFakeUds } from "./_uds_server.js";

describe("SpendwallClient", () => {
  it("policyCheck returns the decision dict (happy path)", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      { status: 200, body: '{"decision":"allowed","alert_caps":["soft"]}' },
    ]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_test" });
      const d = await c.policyCheck({
        agentId: "a1",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
        tags: { env: "test" },
      });
      expect(d.decision).toBe("allowed");
      expect(d.alert_caps).toEqual(["soft"]);

      expect(server.requests).toHaveLength(1);
      const req = server.requests[0]!;
      expect(req.method).toBe("POST");
      expect(req.url).toBe("/v1/policy/check");
      expect(req.headers["authorization"]).toBe("Bearer swk_test");
      const body = JSON.parse(req.body);
      expect(body).toEqual({
        agent_id: "a1",
        provider: "openai",
        model: "gpt-4o",
        estimated_cost_cents: 1,
        tags: { env: "test" },
      });
    } finally {
      await server.close();
    }
  });

  it("policyCheck surfaces the advisory anomaly field when present", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      {
        status: 200,
        body: '{"decision":"allowed","alert_caps":[],"anomaly":{"kind":"cost_outlier","z_score":4.2,"observed_cents":1500}}',
      },
    ]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_test" });
      const d = await c.policyCheck({
        agentId: "a1",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
      });
      expect(d.decision).toBe("allowed");
      expect(d.anomaly).toBeDefined();
      expect(d.anomaly?.kind).toBe("cost_outlier");
      expect(d.anomaly?.z_score).toBe(4.2);
      expect(d.anomaly?.observed_cents).toBe(1500);
    } finally {
      await server.close();
    }
  });

  it("policyCheck leaves anomaly undefined when the daemon reports none", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      { status: 200, body: '{"decision":"allowed","alert_caps":[]}' },
    ]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_test" });
      const d = await c.policyCheck({
        agentId: "a1",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
      });
      expect(d.decision).toBe("allowed");
      expect(d.anomaly).toBeUndefined();
    } finally {
      await server.close();
    }
  });

  it("policyCheckStrict throws BlockedError on blocked decision", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      {
        status: 200,
        body: '{"decision":"blocked","cap_id":"daily","projected_cents":99,"limit_cents":1,"alert_caps":[]}',
      },
    ]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_test" });
      await expect(
        c.policyCheckStrict({
          agentId: "a1",
          provider: "openai",
          model: "gpt-4o",
          estimatedCostCents: 1,
        }),
      ).rejects.toBeInstanceOf(BlockedError);
    } finally {
      await server.close();
    }
  });

  it("policyCheckStrict throws ApprovalRequiredError on approval_required", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      {
        status: 200,
        body: '{"decision":"approval_required","approval_caps":["weekly"],"alert_caps":[]}',
      },
    ]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_test" });
      await expect(
        c.policyCheckStrict({
          agentId: "a1",
          provider: "openai",
          model: "gpt-4o",
          estimatedCostCents: 1,
        }),
      ).rejects.toBeInstanceOf(ApprovalRequiredError);
    } finally {
      await server.close();
    }
  });

  it("observe returns void on 204 (fire-and-forget)", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [{ status: 204, body: "" }]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_test" });
      await c.observe({
        agent_id: "a1",
        provider: "openai",
        model: "gpt-4o",
        source: "sdk_ts",
        estimated_cost_cents: 1,
        decision_str: "allowed",
        outcome: "success",
      });
      expect(server.requests).toHaveLength(1);
      const req = server.requests[0]!;
      expect(req.method).toBe("POST");
      expect(req.url).toBe("/v1/spend/observe");
      const body = JSON.parse(req.body);
      expect(body.source).toBe("sdk_ts");
      expect(req.headers["authorization"]).toBe("Bearer swk_test");
    } finally {
      await server.close();
    }
  });

  it("policyCheck fail-open returns synthetic allowed when daemon is down", async () => {
    const sock = makeSocketPath();
    // No server started. autoSpawn:false pins the down-daemon (no-spawn) intent
    // now that auto-spawn defaults ON.
    const c = new SpendwallClient({
      socketPath: sock,
      bearer: "swk_test",
      failOpen: true,
      autoSpawn: false,
    });
    const d = await c.policyCheck({
      agentId: "a1",
      provider: "openai",
      model: "gpt-4o",
      estimatedCostCents: 1,
    });
    expect(d.decision).toBe("allowed");
  });

  it("observe swallows transport error when daemon is down (fail-open)", async () => {
    const sock = makeSocketPath();
    const c = new SpendwallClient({
      socketPath: sock,
      bearer: "swk_test",
      failOpen: true,
      autoSpawn: false, // pin no-spawn intent: auto-spawn defaults ON
    });
    // Should NOT throw.
    await c.observe({
      agent_id: "a1",
      provider: "openai",
      model: "gpt-4o",
      source: "sdk_ts",
      estimated_cost_cents: 0,
      decision_str: "allowed",
      outcome: "success",
    });
  });

  it("policyCheck rethrows when failOpen is disabled", async () => {
    const sock = makeSocketPath();
    const c = new SpendwallClient({
      socketPath: sock,
      bearer: "swk_test",
      failOpen: false,
      autoSpawn: false, // pin no-spawn intent: auto-spawn defaults ON
    });
    await expect(
      c.policyCheck({
        agentId: "a1",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
      }),
    ).rejects.toBeDefined();
  });

  it("about() succeeds without a bearer token", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      {
        status: 200,
        body: '{"daemon_version":"0.0.2","api_versions_supported":["v1"]}',
      },
    ]);
    // Env hygiene: token discovery must not pick up an ambient SPENDWALL_TOKEN
    // or a real ~/.spendwall/auth.toml — this test asserts "no token sent".
    const savedToken = process.env.SPENDWALL_TOKEN;
    const savedDir = process.env.SPENDWALL_DIR;
    delete process.env.SPENDWALL_TOKEN;
    process.env.SPENDWALL_DIR = dirname(sock); // fresh tmp dir, no auth.toml
    try {
      const c = new SpendwallClient({ socketPath: sock });
      const info = await c.about();
      expect(info.daemon_version).toBe("0.0.2");
      expect(info.api_versions_supported).toEqual(["v1"]);
      const req = server.requests[0]!;
      expect(req.method).toBe("GET");
      expect(req.url).toBe("/v1/about");
      // No bearer token sent for about().
      expect(req.headers["authorization"]).toBeUndefined();
    } finally {
      if (savedToken === undefined) delete process.env.SPENDWALL_TOKEN;
      else process.env.SPENDWALL_TOKEN = savedToken;
      if (savedDir === undefined) delete process.env.SPENDWALL_DIR;
      else process.env.SPENDWALL_DIR = savedDir;
      await server.close();
    }
  });

  it("sends bearer header on every authenticated request", async () => {
    const sock = makeSocketPath();
    const server = startFakeUds(sock, [
      { status: 200, body: '{"decision":"allowed","alert_caps":[]}' },
      { status: 204, body: "" },
    ]);
    try {
      const c = new SpendwallClient({ socketPath: sock, bearer: "swk_abcdef" });
      await c.policyCheck({
        agentId: "a1",
        provider: "openai",
        model: "gpt-4o",
        estimatedCostCents: 1,
      });
      await c.observe({
        agent_id: "a1",
        provider: "openai",
        model: "gpt-4o",
        source: "sdk_ts",
        estimated_cost_cents: 1,
        decision_str: "allowed",
        outcome: "success",
      });
      expect(server.requests).toHaveLength(2);
      for (const r of server.requests) {
        expect(r.headers["authorization"]).toBe("Bearer swk_abcdef");
      }
    } finally {
      await server.close();
    }
  });
});
