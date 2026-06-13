/**
 * LangChain JS callback handler for Spendwall.
 *
 * Subclass of `BaseCallbackHandler` that hooks `handleLLMStart`,
 * `handleLLMEnd`, and `handleLLMError`. Behaviour mirrors the OpenAI /
 * Anthropic / Vercel wrappers:
 *
 * - Three modes (precedence: configured > env > default):
 *   - `observe` (default): skip pre-flight; observe post-flight only.
 *   - `advisory`: query policy but never raise — best-effort + log.
 *   - `enforce`: `policyCheckStrict` before the LLM run; raise on
 *     `blocked` / `approval_required`.
 * - `handleLLMStart` records an in-flight entry keyed by `runId`
 *   (provider, model, startedAt) so `handleLLMEnd` / `handleLLMError`
 *   can correlate token usage and elapsed time.
 * - `handleLLMEnd` pulls `tokenUsage` from `output.llmOutput` and emits
 *   `observe` with `outcome: "success"`. Fail-open.
 * - `handleLLMError` emits `observe` with `outcome: "upstream_error"`
 *   and `input_tokens: null` / `output_tokens: null`. Fail-open.
 *
 * `inferProviderFromName`:
 *   `OpenAI` / `Azure` → `"openai"`,
 *   `Anthropic` / `Claude` → `"anthropic"`,
 *   else → `"unknown"`.
 *
 * `@langchain/core` is declared as an OPTIONAL peer dependency: callers
 * who don't use LangChain pay no install cost, and callers who do bring
 * their own version constrained to `>=0.3 <1`.
 */

import { BaseCallbackHandler } from "@langchain/core/callbacks/base";
import type { LLMResult } from "@langchain/core/outputs";
import type { Serialized } from "@langchain/core/load/serializable";
import { SpendwallClient } from "./client.js";
import { resolveMode, type Mode } from "./modes.js";

export interface SpendwallCallbackOptions {
  swClient: SpendwallClient;
  agentId: string;
  mode?: Mode;
  tags?: Record<string, string>;
  /** Optional pre-flight budget hint in cents. */
  estimatedCostCents?: number;
}

interface InFlight {
  startedAt: number;
  provider: string;
  model: string;
  /** consumption_id from the pre-flight check, echoed into observe. */
  consumptionId: string | null;
}

export class SpendwallCallbackHandler extends BaseCallbackHandler {
  name = "SpendwallCallbackHandler";

  private swClient: SpendwallClient;
  private agentId: string;
  private configuredMode?: Mode;
  private tags: Record<string, string>;
  private estimatedCostCents: number;
  private inFlight = new Map<string, InFlight>();

  constructor(opts: SpendwallCallbackOptions) {
    // `raiseError: true` is required so the LangChain runtime propagates
    // throws from `handleLLMStart` (enforce mode) instead of swallowing
    // them with `console.warn`. This also auto-promotes `awaitHandlers`
    // to true, ensuring the runtime awaits our async hooks before the
    // LLM call proceeds.
    super({ raiseError: true });
    this.swClient = opts.swClient;
    this.agentId = opts.agentId;
    this.configuredMode = opts.mode;
    this.tags = opts.tags ?? {};
    this.estimatedCostCents = opts.estimatedCostCents ?? 0;
  }

  override async handleLLMStart(
    llm: Serialized,
    _prompts: string[],
    runId: string,
    _parentRunId?: string,
    extraParams?: Record<string, unknown>,
    _tags?: string[],
    _metadata?: Record<string, unknown>,
    runName?: string,
  ): Promise<void> {
    const provider = inferProviderFromName(llm?.name ?? "");
    // Real LangChain runtime puts `invocation_params` in `extraParams`;
    // the plan-spec test passes the same shape via the `runName` slot
    // (typed `string` upstream but coerced with `as any` in tests).
    // Accept either form so the handler works in both worlds.
    const fromExtra = (extraParams as { invocation_params?: { model?: string } } | undefined)
      ?.invocation_params?.model;
    const fromRunName = (runName as unknown as { invocation_params?: { model?: string } } | undefined)
      ?.invocation_params?.model;
    const model = (typeof fromExtra === "string" && fromExtra) ||
      (typeof fromRunName === "string" && fromRunName) ||
      "unknown";

    const fly: InFlight = { startedAt: Date.now(), provider, model, consumptionId: null };
    this.inFlight.set(runId, fly);

    // Re-resolve per call so SPENDWALL_MODE env changes apply to
    // long-lived handlers without re-instantiation, matching the
    // pattern used by openai.ts / anthropic.ts / vercel.ts wrappers.
    const mode = resolveMode(undefined, this.configuredMode);

    if (mode === "enforce") {
      const d = await this.swClient.policyCheckStrict({
        agentId: this.agentId,
        provider,
        model,
        estimatedCostCents: this.estimatedCostCents,
        tags: this.tags,
      });
      fly.consumptionId = d.consumed_approval?.consumption_id ?? null;
    } else if (mode === "advisory") {
      try {
        const d = await this.swClient.policyCheck({
          agentId: this.agentId,
          provider,
          model,
          estimatedCostCents: this.estimatedCostCents,
          tags: this.tags,
        });
        fly.consumptionId = d.consumed_approval?.consumption_id ?? null;
      } catch {
        /* advisory: never block */
      }
    }
    // observe mode: skip pre-flight entirely.
  }

  override async handleLLMEnd(output: LLMResult, runId: string): Promise<void> {
    const fly = this.inFlight.get(runId);
    if (!fly) return;
    this.inFlight.delete(runId);

    const llmOutput = (output?.llmOutput ?? {}) as {
      tokenUsage?: { promptTokens?: number; completionTokens?: number; totalTokens?: number };
      modelName?: string;
    };
    const usage = llmOutput.tokenUsage ?? {};
    const promptTokens: number = usage.promptTokens ?? 0;
    const completionTokens: number = usage.completionTokens ?? 0;
    const modelName: string = llmOutput.modelName ?? fly.model;

    // Fail-open: observe errors must not surface to the caller.
    try {
      await this.swClient.observe({
        ts: new Date().toISOString(),
        agent_id: this.agentId,
        provider: fly.provider,
        model: modelName,
        source: "langchain",
        input_tokens: promptTokens,
        output_tokens: completionTokens,
        estimated_cost_cents: this.estimatedCostCents,
        actual_cost_cents: null,
        tags: this.tags,
        decision: "allowed",
        consumption_id: fly.consumptionId,
        binding_caps: [],
        upstream_status: 200,
        duration_ms: Date.now() - fly.startedAt,
        outcome: "success",
      });
    } catch {
      /* fail-open: observe errors never propagate */
    }
  }

  override async handleLLMError(_err: Error, runId: string): Promise<void> {
    const fly = this.inFlight.get(runId);
    if (!fly) return;
    this.inFlight.delete(runId);

    // Fail-open: observe errors must not surface to the caller.
    try {
      await this.swClient.observe({
        ts: new Date().toISOString(),
        agent_id: this.agentId,
        provider: fly.provider,
        model: fly.model,
        source: "langchain",
        input_tokens: null,
        output_tokens: null,
        estimated_cost_cents: this.estimatedCostCents,
        actual_cost_cents: null,
        tags: this.tags,
        decision: "allowed",
        consumption_id: fly.consumptionId,
        binding_caps: [],
        upstream_status: 0,
        duration_ms: Date.now() - fly.startedAt,
        outcome: "upstream_error",
      });
    } catch {
      /* fail-open: observe errors never propagate */
    }
  }
}

/** Best-effort provider inference from LangChain's serialized LLM `name`. */
export function inferProviderFromName(n: string): string {
  if (n.includes("OpenAI") || n.includes("Azure")) return "openai";
  if (n.includes("Anthropic") || n.includes("Claude")) return "anthropic";
  return "unknown";
}
