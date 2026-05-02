import { describe, it, expect, beforeEach, vi } from "vitest";
import { createSpendwallVercelMiddleware } from "../src/vercel.js";

const fakeSw = () => ({
  policyCheck: vi.fn(async () => ({ decision: "allowed" as const, alert_caps: [] })),
  policyCheckStrict: vi.fn(async () => ({ decision: "allowed" as const })),
  observe: vi.fn(async () => { /* 204 */ }),
});

describe("vercel middleware", () => {
  it("calls policyCheckStrict in enforce mode and observe post-flight", async () => {
    const sw = fakeSw();
    const mw = createSpendwallVercelMiddleware({ swClient: sw as any, agentId: "agent-x", mode: "enforce" });

    // Simulate Vercel calling wrapGenerate.
    const result = { text: "hi", usage: { promptTokens: 10, completionTokens: 5 } };
    const doGenerate = vi.fn(async () => result);
    const wrapped = mw.wrapGenerate({
      doGenerate,
      params: { providerMetadata: { provider: "openai" }, model: "gpt-4o", messages: [] },
    });
    const out = await wrapped;
    expect(out).toBe(result);
    expect(sw.policyCheckStrict).toHaveBeenCalledTimes(1);
    expect(sw.observe).toHaveBeenCalledTimes(1);
    const observed = sw.observe.mock.calls[0][0];
    expect(observed.input_tokens).toBe(10);
    expect(observed.output_tokens).toBe(5);
    expect(observed.source).toBe("sdk_ts");
  });

  it("skips policyCheck in observe mode (no upstream block)", async () => {
    const sw = fakeSw();
    const mw = createSpendwallVercelMiddleware({ swClient: sw as any, agentId: "agent-x", mode: "observe" });
    const doGenerate = vi.fn(async () => ({ text: "ok", usage: { promptTokens: 1, completionTokens: 1 } }));
    await mw.wrapGenerate({ doGenerate, params: { providerMetadata: { provider: "anthropic" }, model: "claude-3-5-sonnet-20241022", messages: [] } });
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(sw.observe).toHaveBeenCalledTimes(1);
  });

  it("propagates BlockedError from policyCheckStrict in enforce mode without calling doGenerate", async () => {
    const sw = fakeSw();
    // Use positional constructor matching the actual BlockedError signature.
    sw.policyCheckStrict = vi.fn(async () => { throw new (await import("../src/errors.js")).BlockedError("c", 99, 1); });
    const mw = createSpendwallVercelMiddleware({ swClient: sw as any, agentId: "agent-x", mode: "enforce" });
    const doGenerate = vi.fn();
    await expect(mw.wrapGenerate({ doGenerate, params: { providerMetadata: { provider: "openai" }, model: "gpt-4o", messages: [] } }))
      .rejects.toMatchObject({ name: "BlockedError" });
    expect(doGenerate).not.toHaveBeenCalled();
  });
});
