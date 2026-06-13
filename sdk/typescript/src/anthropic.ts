/**
 * Wrap an `@anthropic-ai/sdk` Anthropic client so every call to
 * `messages.create` routes through Spendwall. Same three-mode logic
 * as the OpenAI wrapper.
 */

import { SpendwallClient } from "./client.js";
import { resolveMode, type Mode } from "./modes.js";

export interface SpendwallAnthropicOptions {
  swClient?: SpendwallClient;
  agentId?: string;
  mode?: Mode;
  tags?: Record<string, string>;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyMethod = (...args: any[]) => unknown;

export interface AnthropicLike {
  messages: { create: AnyMethod };
}

interface UpstreamUsage {
  input_tokens?: number | null;
  output_tokens?: number | null;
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

export function createSpendwallAnthropic<T extends AnthropicLike>(
  client: T,
  opts: SpendwallAnthropicOptions = {},
): T {
  const sw = opts.swClient ?? new SpendwallClient();
  const agentId = opts.agentId ?? "anonymous";
  const tags = opts.tags ?? {};
  const configuredMode = opts.mode;

  const original = client.messages.create.bind(client.messages);
  const patched = async (...callArgs: unknown[]): Promise<unknown> => {
    const first = (callArgs[0] ?? {}) as CallArgs & { messages?: unknown };
    const model = typeof first.model === "string" ? first.model : "unknown";
    const callMode = resolveMode(undefined, configuredMode);
    const estInput = approxBytesToTokens(first.messages);

    let consumptionId: string | null = null;
    if (callMode === "enforce") {
      const d = await sw.policyCheckStrict({
        agentId,
        provider: "anthropic",
        model,
        estimatedCostCents: 0,
        tags,
      });
      consumptionId = d.consumed_approval?.consumption_id ?? null;
    } else if (callMode === "advisory") {
      try {
        const d = await sw.policyCheck({
          agentId,
          provider: "anthropic",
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
        provider: "anthropic",
        model,
        source: "sdk_ts",
        input_tokens: usage?.input_tokens ?? null,
        output_tokens: usage?.output_tokens ?? null,
        estimated_cost_cents: 0,
        actual_cost_cents: null,
        decision: "allowed",
        consumption_id: consumptionId,
        binding_caps: [],
        tags,
        outcome: "success",
        operation: "messages.create",
      });
      return result;
    } catch (e) {
      await sw.observe({
        agent_id: agentId,
        provider: "anthropic",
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
        operation: "messages.create",
      });
      throw e;
    }
  };

  client.messages.create = patched as AnyMethod;
  return client;
}
