/**
 * Mode resolution for the Spendwall SDK.
 *
 * Three modes:
 * - `observe` (default): policy checks are skipped; only post-flight
 *   audit events are emitted.
 * - `advisory`: policy is consulted but the call always proceeds; any
 *   decision other than `allowed` is logged but never raised.
 * - `enforce`: policy is consulted strictly; `blocked` and
 *   `approval_required` decisions raise before the upstream is called.
 *
 * Precedence (highest first): per-call argument > value configured on the
 * wrap call > `SPENDWALL_MODE` environment variable > default (`observe`).
 */

export type Mode = "observe" | "advisory" | "enforce";

const VALID: readonly Mode[] = ["observe", "advisory", "enforce"] as const;
const ENV_VAR = "SPENDWALL_MODE";
const DEFAULT_MODE: Mode = "observe";

function isMode(value: unknown): value is Mode {
  return typeof value === "string" && (VALID as readonly string[]).includes(value);
}

/**
 * Resolve the effective mode given the per-call and configured overrides
 * (with the environment as a final fallback before the hard-coded default).
 *
 * @throws Error if any provided value (per-call, configured, or env) is not a valid mode.
 */
export function resolveMode(perCall?: string, configured?: Mode): Mode {
  const envValue = process.env[ENV_VAR];
  const candidates: Array<string | undefined> = [perCall, configured, envValue];
  for (const candidate of candidates) {
    if (candidate == null || candidate === "") continue;
    if (!isMode(candidate)) {
      throw new Error(
        `invalid spendwall mode: ${JSON.stringify(candidate)}; expected one of ${VALID.join(", ")}`,
      );
    }
    return candidate;
  }
  return DEFAULT_MODE;
}
