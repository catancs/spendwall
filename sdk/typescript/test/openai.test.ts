import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

import { createSpendwallOpenAI } from "../src/openai.js";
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

function fakeOpenAI(): {
  chat: { completions: { create: ReturnType<typeof vi.fn> } };
  responses: { create: ReturnType<typeof vi.fn> };
} {
  return {
    chat: {
      completions: {
        create: vi.fn().mockResolvedValue({
          id: "x",
          model: "gpt-4o",
          usage: { prompt_tokens: 11, completion_tokens: 7 },
        }),
      },
    },
    responses: {
      create: vi.fn().mockResolvedValue({
        id: "r",
        model: "gpt-4o",
        usage: { prompt_tokens: 5, completion_tokens: 3 },
      }),
    },
  };
}

describe("createSpendwallOpenAI", () => {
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
    const oa = fakeOpenAI();
    const sw = fakeSwClient();
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake client implements only the structural shape
      swClient: sw,
      agentId: "a1",
    });
    const out = (await wrapped.chat.completions.create({ model: "gpt-4o", messages: [] })) as {
      id: string;
    };
    expect(out.id).toBe("x");
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(sw.policyCheck).not.toHaveBeenCalled();
    expect(sw.observe).toHaveBeenCalledOnce();
    const observed = sw.observe.mock.calls[0]![0] as Record<string, unknown>;
    expect(observed["source"]).toBe("sdk_ts");
    expect(observed["provider"]).toBe("openai");
    expect(observed["model"]).toBe("gpt-4o");
    expect(observed["input_tokens"]).toBe(11);
    expect(observed["output_tokens"]).toBe(7);
    expect(observed["outcome"]).toBe("success");
  });

  it("enforce blocked: raises BlockedError before forwarding upstream", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const oa = fakeOpenAI();
    const upstreamSpy = oa.chat.completions.create;
    const sw = fakeSwClient();
    sw.policyCheckStrict.mockRejectedValue(new BlockedError("daily", 100, 50));
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await expect(
      wrapped.chat.completions.create({ model: "gpt-4o", messages: [] }),
    ).rejects.toBeInstanceOf(BlockedError);
    expect(upstreamSpy).not.toHaveBeenCalled();
    // No observe in this path: upstream was never called and pre-flight raised.
    expect(sw.observe).not.toHaveBeenCalled();
  });

  it("advisory mode: policyCheck consulted but errors suppressed; upstream always proceeds", async () => {
    process.env.SPENDWALL_MODE = "advisory";
    const oa = fakeOpenAI();
    const upstreamSpy = oa.chat.completions.create;
    const sw = fakeSwClient();
    sw.policyCheck.mockRejectedValue(new Error("daemon down"));
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    const out = (await wrapped.chat.completions.create({
      model: "gpt-4o",
      messages: [],
    })) as { id: string };
    expect(out.id).toBe("x");
    expect(sw.policyCheck).toHaveBeenCalledOnce();
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(upstreamSpy).toHaveBeenCalledOnce();
    expect(sw.observe).toHaveBeenCalledOnce();
  });

  it("mode precedence: configured at wrap > env (env=enforce, configured=observe)", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const oa = fakeOpenAI();
    const sw = fakeSwClient();
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
      mode: "observe",
    });
    await wrapped.chat.completions.create({ model: "gpt-4o", messages: [] });
    expect(sw.policyCheckStrict).not.toHaveBeenCalled();
    expect(sw.policyCheck).not.toHaveBeenCalled();
    expect(sw.observe).toHaveBeenCalledOnce();
  });

  it("observes upstream_error and rethrows when upstream fails", async () => {
    process.env.SPENDWALL_MODE = "observe";
    const oa = fakeOpenAI();
    oa.chat.completions.create.mockRejectedValue(new Error("rate-limited"));
    const sw = fakeSwClient();
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await expect(
      wrapped.chat.completions.create({ model: "gpt-4o", messages: [] }),
    ).rejects.toThrow("rate-limited");
    expect(sw.observe).toHaveBeenCalledOnce();
    expect(sw.observe.mock.calls[0]![0]).toMatchObject({ outcome: "upstream_error" });
  });

  it("patches both chat.completions.create and responses.create", async () => {
    process.env.SPENDWALL_MODE = "observe";
    const oa = fakeOpenAI();
    const responsesSpy = oa.responses.create;
    const sw = fakeSwClient();
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await wrapped.responses.create({ model: "gpt-4o", input: "hi" });
    expect(responsesSpy).toHaveBeenCalledOnce();
    expect(sw.observe).toHaveBeenCalledOnce();
  });

  it("enforce mode: threads consumption_id from check into observe and sends `decision`", async () => {
    process.env.SPENDWALL_MODE = "enforce";
    const oa = fakeOpenAI();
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
    const wrapped = createSpendwallOpenAI(oa, {
      // @ts-expect-error — fake structural client
      swClient: sw,
      agentId: "a1",
    });
    await wrapped.chat.completions.create({ model: "gpt-4o", messages: [] });
    const observed = sw.observe.mock.calls[0]![0] as Record<string, unknown>;
    expect(observed["consumption_id"]).toBe("swc_42");
    expect(observed["decision"]).toBe("allowed");
    expect(observed["decision_str"]).toBeUndefined();
  });
});
