import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

import { createSpendwallAnthropic } from "../src/anthropic.js";
import { BlockedError } from "../src/errors.js";

interface FakeSwClient {
  policyCheckStrict: ReturnType<typeof vi.fn>;
  policyCheck: ReturnType<typeof vi.fn>;
  observe: ReturnType<typeof vi.fn>;
  about: ReturnType<typeof vi.fn>;
}

function fakeSwClient(): FakeSwClient {
  return {
    policyCheckStrict: vi.fn().mockResolvedValue({ decision: "allowed" }),
    policyCheck: vi.fn().mockResolvedValue({ decision: "allowed" }),
    observe: vi.fn().mockResolvedValue(undefined),
    about: vi.fn(),
  };
}

function fakeAnthropic(): { messages: { create: ReturnType<typeof vi.fn> } } {
  return {
    messages: {
      create: vi.fn().mockResolvedValue({
        id: "msg",
        model: "claude-3-5-sonnet-20241022",
        usage: { input_tokens: 13, output_tokens: 5 },
      }),
    },
  };
}

describe("createSpendwallAnthropic", () => {
  let savedEnv: string | undefined;
  beforeEach(() => {
    savedEnv = process.env.SPENDWALL_MODE;
    delete process.env.SPENDWALL_MODE;
  });
  afterEach(() => {
    if (savedEnv === undefined) delete process.env.SPENDWALL_MODE;
    else process.env.SPENDWALL_MODE = savedEnv;
  });

  it("observe mode: passes through, no policy check, observes post-flight", async () => {
    process.env.SPENDWALL_MODE = "observe";
    const an = fakeAnthropic();
    const sw = fakeSwClient();
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    const out = (await wrapped.messages.create({
      model: "claude-3-5-sonnet-20241022",
      messages: [],
    })) as { id: string };
    expect(out.id).toBe("msg");
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(sw.policyCheck).not.toHaveBeenCalled();
    expect(sw.observe).toHaveBeenCalledOnce();
    const observed = sw.observe.mock.calls[0]![0] as Record<string, unknown>;
    expect(observed["provider"]).toBe("anthropic");
    expect(observed["source"]).toBe("sdk_ts");
    expect(observed["input_tokens"]).toBe(13);
    expect(observed["output_tokens"]).toBe(5);
    expect(observed["outcome"]).toBe("success");
  });

  it("enforce blocked: raises BlockedError before forwarding upstream", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const an = fakeAnthropic();
    const upstreamSpy = an.messages.create;
    const sw = fakeSwClient();
    sw.policyCheckStrict.mockRejectedValue(new BlockedError("daily", 100, 50));
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await expect(
      wrapped.messages.create({ model: "claude-3-5-sonnet-20241022", messages: [] }),
    ).rejects.toBeInstanceOf(BlockedError);
    expect(upstreamSpy).not.toHaveBeenCalled();
    expect(sw.observe).not.toHaveBeenCalled();
  });

  it("advisory mode: policyCheck consulted but errors suppressed; upstream proceeds", async () => {
    process.env.SPENDWALL_MODE = "advisory";
    const an = fakeAnthropic();
    const upstreamSpy = an.messages.create;
    const sw = fakeSwClient();
    sw.policyCheck.mockRejectedValue(new Error("daemon down"));
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    const out = (await wrapped.messages.create({
      model: "claude-3-5-sonnet-20241022",
      messages: [],
    })) as { id: string };
    expect(out.id).toBe("msg");
    expect(sw.policyCheck).toHaveBeenCalledOnce();
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(upstreamSpy).toHaveBeenCalledOnce();
    expect(sw.observe).toHaveBeenCalledOnce();
  });

  it("mode precedence: configured > env (env=enforce, configured=observe)", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const an = fakeAnthropic();
    const sw = fakeSwClient();
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
      mode: "observe",
    });
    await wrapped.messages.create({ model: "claude-3-5-sonnet-20241022", messages: [] });
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(sw.policyCheck).not.toHaveBeenCalled();
    expect(sw.observe).toHaveBeenCalledOnce();
  });

  it("observes upstream_error and rethrows when upstream fails", async () => {
    process.env.SPENDWALL_MODE = "observe";
    const an = fakeAnthropic();
    an.messages.create.mockRejectedValue(new Error("rate-limited"));
    const sw = fakeSwClient();
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await expect(
      wrapped.messages.create({ model: "claude-3-5-sonnet-20241022", messages: [] }),
    ).rejects.toThrow("rate-limited");
    expect(sw.observe).toHaveBeenCalledOnce();
    expect(sw.observe.mock.calls[0]![0]).toMatchObject({ outcome: "upstream_error" });
  });

  it("enforce mode: threads consumption_id from check into observe and sends `decision`", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const an = fakeAnthropic();
    const sw = fakeSwClient();
    sw.policyCheckStrict.mockResolvedValue({
      decision: "allowed",
      consumed_approval: {
        approval_id: "swa_1",
        consumption_id: "swc_42",
        amount_cents: 100,
        remaining_cents: 900,
      },
    });
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await wrapped.messages.create({ model: "claude-3-5-sonnet-20241022", messages: [] });
    const observed = sw.observe.mock.calls[0]![0] as Record<string, unknown>;
    expect(observed["consumption_id"]).toBe("swc_42");
    expect(observed["decision"]).toBe("allowed");
    expect(observed["decision_str"]).toBeUndefined();
  });

  it("enforce mode without consumption: observe carries null consumption_id", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const an = fakeAnthropic();
    const sw = fakeSwClient(); // policyCheckStrict resolves { decision: "allowed" }
    const wrapped = createSpendwallAnthropic(an, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await wrapped.messages.create({ model: "claude-3-5-sonnet-20241022", messages: [] });
    const observed = sw.observe.mock.calls[0]![0] as Record<string, unknown>;
    expect(observed["consumption_id"]).toBeNull();
  });
});
