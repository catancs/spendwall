import { describe, it, expect, vi } from "vitest";
import { SpendwallCallbackHandler } from "../src/langchain.js";

const fakeSw = () => ({
  policyCheck: vi.fn(async () => ({ decision: "allowed" as const, alert_caps: [] })),
  policyCheckStrict: vi.fn(async () => ({ decision: "allowed" as const })),
  observe: vi.fn(async () => { /* 204 */ }),
});

describe("SpendwallCallbackHandler", () => {
  it("calls policyCheckStrict in enforce on handleLLMStart", async () => {
    const sw = fakeSw();
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "enforce" });
    await cb.handleLLMStart(
      { name: "ChatOpenAI" } as any,
      ["hello world"],
      "rid-1",
      undefined, undefined, undefined, undefined,
      { invocation_params: { model: "gpt-4o" } } as any,
    );
    expect(sw.policyCheckStrict).toHaveBeenCalledTimes(1);
  });

  it("calls observe with token usage on handleLLMEnd", async () => {
    const sw = fakeSw();
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "observe" });
    const result = {
      generations: [[{ text: "hi" }]],
      llmOutput: { tokenUsage: { promptTokens: 12, completionTokens: 8, totalTokens: 20 }, modelName: "gpt-4o" },
    };
    await cb.handleLLMStart(
      { name: "ChatOpenAI" } as any,
      ["hello"],
      "rid-2",
      undefined, undefined, undefined, undefined,
      { invocation_params: { model: "gpt-4o" } } as any,
    );
    await cb.handleLLMEnd(result as any, "rid-2");
    expect(sw.observe).toHaveBeenCalledTimes(1);
    const observed = sw.observe.mock.calls[0][0] as Record<string, unknown>;
    expect(observed.input_tokens).toBe(12);
    expect(observed.output_tokens).toBe(8);
    expect(observed.model).toBe("gpt-4o");
  });

  it("emits upstream_error outcome on handleLLMError", async () => {
    const sw = fakeSw();
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "observe" });
    await cb.handleLLMStart(
      { name: "ChatOpenAI" } as any,
      ["x"],
      "rid-3",
      undefined, undefined, undefined, undefined,
      { invocation_params: { model: "gpt-4o" } } as any,
    );
    await cb.handleLLMError(new Error("boom"), "rid-3");
    const observed = sw.observe.mock.calls[0][0] as Record<string, unknown>;
    expect(observed.outcome).toBe("upstream_error");
  });
});
