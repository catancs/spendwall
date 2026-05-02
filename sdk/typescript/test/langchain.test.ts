import { describe, it, expect, vi } from "vitest";
import { SpendwallCallbackHandler, inferProviderFromName } from "../src/langchain.js";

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

  it("propagates raiseError=true to BaseCallbackHandler so LangChain runtime re-throws", () => {
    const sw = fakeSw();
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "enforce" });
    expect((cb as unknown as { raiseError: boolean }).raiseError).toBe(true);
  });

  it("handleLLMStart propagates policyCheckStrict rejection in enforce mode", async () => {
    const sw = fakeSw();
    sw.policyCheckStrict.mockRejectedValueOnce(new Error("blocked"));
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "enforce" });
    await expect(
      cb.handleLLMStart(
        { name: "ChatOpenAI" } as any,
        ["hello"],
        "rid-enforce-throw",
        undefined, undefined, undefined, undefined,
        { invocation_params: { model: "gpt-4o" } } as any,
      ),
    ).rejects.toThrow("blocked");
  });

  it("handleLLMStart swallows policyCheck errors in advisory mode and still records in-flight", async () => {
    const sw = fakeSw();
    sw.policyCheck.mockRejectedValueOnce(new Error("transient"));
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "advisory" });
    await expect(
      cb.handleLLMStart(
        { name: "ChatOpenAI" } as any,
        ["hello"],
        "rid-advisory-swallow",
        undefined, undefined, undefined, undefined,
        { invocation_params: { model: "gpt-4o" } } as any,
      ),
    ).resolves.toBeUndefined();

    // In-flight entry must still be recorded so a subsequent end-of-call
    // observation can be emitted.
    const result = {
      generations: [[{ text: "ok" }]],
      llmOutput: { tokenUsage: { promptTokens: 1, completionTokens: 2, totalTokens: 3 }, modelName: "gpt-4o" },
    };
    await cb.handleLLMEnd(result as any, "rid-advisory-swallow");
    expect(sw.observe).toHaveBeenCalledTimes(1);
  });

  it("handleLLMEnd is fail-open when observe rejects", async () => {
    const sw = fakeSw();
    sw.observe.mockRejectedValueOnce(new Error("audit-down"));
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "observe" });
    await cb.handleLLMStart(
      { name: "ChatOpenAI" } as any,
      ["hi"],
      "rid-end-failopen",
      undefined, undefined, undefined, undefined,
      { invocation_params: { model: "gpt-4o" } } as any,
    );
    const result = {
      generations: [[{ text: "hi" }]],
      llmOutput: { tokenUsage: { promptTokens: 1, completionTokens: 1, totalTokens: 2 }, modelName: "gpt-4o" },
    };
    await expect(cb.handleLLMEnd(result as any, "rid-end-failopen")).resolves.toBeUndefined();
  });

  it("handleLLMError is fail-open when observe rejects", async () => {
    const sw = fakeSw();
    sw.observe.mockRejectedValueOnce(new Error("audit-down"));
    const cb = new SpendwallCallbackHandler({ swClient: sw as any, agentId: "agent-l", mode: "observe" });
    await cb.handleLLMStart(
      { name: "ChatOpenAI" } as any,
      ["hi"],
      "rid-err-failopen",
      undefined, undefined, undefined, undefined,
      { invocation_params: { model: "gpt-4o" } } as any,
    );
    await expect(cb.handleLLMError(new Error("boom"), "rid-err-failopen")).resolves.toBeUndefined();
  });

  it("inferProviderFromName maps known and unknown LLM names", () => {
    expect(inferProviderFromName("ChatOpenAI")).toBe("openai");
    expect(inferProviderFromName("AzureChatOpenAI")).toBe("openai");
    expect(inferProviderFromName("ChatAnthropic")).toBe("anthropic");
    expect(inferProviderFromName("ClaudeViaBedrock")).toBe("anthropic");
    expect(inferProviderFromName("CohereLLM")).toBe("unknown");
  });
});
