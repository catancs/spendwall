/**
 * Vercel AI SDK middleware for Spendwall.
 *
 * Use `createSpendwallVercelMiddleware` to produce an object compatible with
 * Vercel AI SDK v4+ `wrapLanguageModel({ model, middleware })`.
 *
 * Three modes (precedence: configured > env > default):
 * - `observe` (default): skip policy pre-flight, observe post-flight only.
 * - `advisory`: query policy but never raise; always proceed.
 * - `enforce`: `policyCheckStrict` before the model call; raise on block/approval.
 *
 * Observe calls are fail-open: errors are swallowed so a missing or
 * misconfigured daemon cannot break model calls.
 */

import { SpendwallClient } from "./client.js";
import { resolveMode, type Mode } from "./modes.js";

export interface VercelMwOptions {
  swClient: SpendwallClient;
  agentId: string;
  mode?: Mode;
  tags?: Record<string, string>;
  /** Optional pre-flight budget hint in cents. */
  estimatedCostCents?: number;
}

/**
 * Argument shape this middleware expects from `wrapLanguageModel`.
 *
 * NOTE (M1 Plan-3 review): the real Vercel `ai@4` `LanguageModelV1Middleware`
 * passes `{ model: LanguageModelV1, params: LanguageModelV1CallOptions, ... }`,
 * where `model.provider` / `model.modelId` carry the provider+model identity
 * and `params.providerMetadata` is keyed by provider name (e.g. `{ openai: {...} }`).
 * The shape declared below was written against a draft spec and may need
 * adjustment when the gauntlet exercises real `ai@4` integration in Phase 10.
 * If you're hitting `undefined` at runtime, this is the first place to look.
 */
export interface VercelGenerateParams {
  providerMetadata: { provider: string };
  model: string;
  messages: unknown[];
}

export function createSpendwallVercelMiddleware(opts: VercelMwOptions) {
  const { swClient, agentId } = opts;
  const tags = opts.tags ?? {};
  const configuredMode = opts.mode;

  return {
    middlewareVersion: "v1" as const,

    async wrapGenerate(args: {
      doGenerate: () => Promise<unknown>;
      params: VercelGenerateParams;
    }): Promise<unknown> {
      const mode = resolveMode(undefined, configuredMode);

      let consumptionId: string | null = null;
      if (mode === "enforce") {
        const d = await swClient.policyCheckStrict({
          agentId,
          provider: args.params.providerMetadata.provider,
          model: args.params.model,
          estimatedCostCents: opts.estimatedCostCents ?? 0,
          tags,
        });
        consumptionId = d.consumed_approval?.consumption_id ?? null;
      } else if (mode === "advisory") {
        // Advisory: consult policy but never block — best-effort, swallow errors.
        try {
          const d = await swClient.policyCheck({
            agentId,
            provider: args.params.providerMetadata.provider,
            model: args.params.model,
            estimatedCostCents: opts.estimatedCostCents ?? 0,
            tags,
          });
          consumptionId = d.consumed_approval?.consumption_id ?? null;
        } catch { /* advisory: never block */ }
      }
      // observe mode: skip pre-flight entirely.

      const result = await args.doGenerate() as Record<string, unknown> | null | undefined;
      const usage = (result as { usage?: { promptTokens?: number; completionTokens?: number } } | null)?.usage;
      const promptTokens: number = usage?.promptTokens ?? 0;
      const completionTokens: number = usage?.completionTokens ?? 0;

      // Fail-open: observe errors must not surface to the caller.
      try {
        await swClient.observe({
          ts: new Date().toISOString(),
          agent_id: agentId,
          provider: args.params.providerMetadata.provider,
          model: args.params.model,
          source: "sdk_ts",
          input_tokens: promptTokens,
          output_tokens: completionTokens,
          estimated_cost_cents: opts.estimatedCostCents ?? 0,
          actual_cost_cents: null,
          tags,
          decision: "allowed",
          consumption_id: consumptionId,
          binding_caps: [],
          upstream_status: 200,
          duration_ms: null,
          outcome: "success",
        });
      } catch { /* fail-open: observe errors never propagate */ }

      return result;
    },

    async wrapStream(args: {
      doStream: () => Promise<unknown>;
      params: VercelGenerateParams;
    }): Promise<unknown> {
      const mode = resolveMode(undefined, configuredMode);

      let consumptionId: string | null = null;
      if (mode === "enforce") {
        const d = await swClient.policyCheckStrict({
          agentId,
          provider: args.params.providerMetadata.provider,
          model: args.params.model,
          estimatedCostCents: opts.estimatedCostCents ?? 0,
          tags,
        });
        consumptionId = d.consumed_approval?.consumption_id ?? null;
      } else if (mode === "advisory") {
        // Advisory: consult policy but never block — best-effort, swallow errors.
        try {
          const d = await swClient.policyCheck({
            agentId,
            provider: args.params.providerMetadata.provider,
            model: args.params.model,
            estimatedCostCents: opts.estimatedCostCents ?? 0,
            tags,
          });
          consumptionId = d.consumed_approval?.consumption_id ?? null;
        } catch { /* advisory: never block */ }
      }
      // observe mode: skip pre-flight entirely.

      const stream = await args.doStream() as { usage?: Promise<{ promptTokens?: number; completionTokens?: number }> } | null;

      // Vercel returns { stream, usage } where `usage` is a Promise that resolves
      // after the stream completes with final token counts. Subscribe post-flight.
      // Fail-open: any error in usage resolution or observe must not propagate.
      stream?.usage
        ?.then((u) => {
          return swClient.observe({
            ts: new Date().toISOString(),
            agent_id: agentId,
            provider: args.params.providerMetadata.provider,
            model: args.params.model,
            source: "sdk_ts",
            input_tokens: u?.promptTokens ?? 0,
            output_tokens: u?.completionTokens ?? 0,
            estimated_cost_cents: opts.estimatedCostCents ?? 0,
            actual_cost_cents: null,
            tags,
            decision: "allowed",
            consumption_id: consumptionId,
            binding_caps: [],
            upstream_status: 200,
            duration_ms: null,
            outcome: "success",
          });
        })
        .catch(() => { /* fail-open: usage/observe errors never propagate */ });

      return stream;
    },
  };
}

