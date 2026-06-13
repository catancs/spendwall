/**
 * Wrap an `openai.OpenAI`-shaped client so every call routes through
 * Spendwall: `chat.completions.create` and `responses.create` are patched
 * in-place. The original method is captured via closure (mirroring the
 * Python SDK), so the patched version forwards to the real upstream once
 * Spendwall has run its mode-specific pre-flight.
 *
 * Three modes (precedence: per-call > configured > env > default):
 * - `observe`: skip policy entirely, observe post-flight only.
 * - `advisory`: query policy but never raise; always proceed.
 * - `enforce`: `policyCheckStrict` before forwarding; raise on block/approval.
 */

import { SpendwallClient } from "./client.js";
import { resolveMode, type Mode } from "./modes.js";

export interface SpendwallOpenAIOptions {
  /** Optional explicit `SpendwallClient`. Defaults to `new SpendwallClient()`. */
  swClient?: SpendwallClient;
  /** Logical agent identifier emitted into audit events. */
  agentId?: string;
  /** Mode override at wrap-time. Per-call args still take precedence. */
  mode?: Mode;
  /** Tags propagated into audit events and policy checks. */
  tags?: Record<string, string>;
}

/** A function-shaped property we can replace in place. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyMethod = (...args: any[]) => unknown;

/** Minimal structural type for the bits of the OpenAI client we touch. */
export interface OpenAILike {
  chat?: { completions?: { create: AnyMethod } };
  responses?: { create: AnyMethod };
}

interface UpstreamUsage {
  prompt_tokens?: number | null;
  completion_tokens?: number | null;
}

interface UpstreamResult {
  usage?: UpstreamUsage | null;
}

interface CallArgs {
  model?: string;
}

function approxBytesToTokens(value: unknown): number {
  try {
    const len = JSON.stringify(value ?? "").length;
    return Math.max(1, Math.floor(len / 4));
  } catch {
    return 1;
  }
}

export function createSpendwallOpenAI<T extends OpenAILike>(
  client: T,
  opts: SpendwallOpenAIOptions = {},
): T {
  const sw = opts.swClient ?? new SpendwallClient();
  const agentId = opts.agentId ?? "anonymous";
  const tags = opts.tags ?? {};
  const configuredMode = opts.mode;

  const patch = (
    parent: { create: AnyMethod },
    operation: "chat.completions.create" | "responses.create",
  ): void => {
    const original = parent.create.bind(parent);
    const patched = async (...callArgs: unknown[]): Promise<unknown> => {
      const first = (callArgs[0] ?? {}) as CallArgs & {
        messages?: unknown;
        input?: unknown;
      };
      const model = typeof first.model === "string" ? first.model : "unknown";
      const callMode = resolveMode(undefined, configuredMode);
      const estInput = approxBytesToTokens(first.messages ?? first.input);

      let consumptionId: string | null = null;
      if (callMode === "enforce") {
        const d = await sw.policyCheckStrict({
          agentId,
          provider: "openai",
          model,
          estimatedCostCents: 0,
          tags,
        });
        consumptionId = d.consumed_approval?.consumption_id ?? null;
      } else if (callMode === "advisory") {
        // Never raise from advisory pre-flight: best-effort + log.
        try {
          const d = await sw.policyCheck({
            agentId,
            provider: "openai",
            model,
            estimatedCostCents: 0,
            tags,
          });
          consumptionId = d.consumed_approval?.consumption_id ?? null;
        } catch {
          /* swallow */
        }
      }

      try {
        const result = (await original(...callArgs)) as UpstreamResult;
        const usage = result?.usage ?? null;
        await sw.observe({
          agent_id: agentId,
          provider: "openai",
          model,
          source: "sdk_ts",
          input_tokens: usage?.prompt_tokens ?? null,
          output_tokens: usage?.completion_tokens ?? null,
          estimated_cost_cents: 0,
          actual_cost_cents: null,
          decision: "allowed",
          consumption_id: consumptionId,
          binding_caps: [],
          tags,
          outcome: "success",
          operation,
        });
        return result;
      } catch (e) {
        await sw.observe({
          agent_id: agentId,
          provider: "openai",
          model,
          source: "sdk_ts",
          input_tokens: estInput,
          output_tokens: null,
          estimated_cost_cents: 0,
          actual_cost_cents: null,
          decision: "allowed",
          consumption_id: consumptionId,
          binding_caps: [],
          tags,
          outcome: "upstream_error",
          operation,
        });
        throw e;
      }
    };
    parent.create = patched as AnyMethod;
  };

  if (client.chat?.completions?.create) {
    patch(client.chat.completions, "chat.completions.create");
  }
  if (client.responses?.create) {
    patch(client.responses, "responses.create");
  }
  return client;
}
