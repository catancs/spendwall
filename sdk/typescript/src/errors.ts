/**
 * Error hierarchy for the Spendwall SDK.
 *
 * All Spendwall-thrown errors extend {@link SpendwallError}, which itself
 * extends the platform `Error`. Every subclass carries structured fields
 * so callers can recover cap IDs, projected/limit cents, etc., without
 * parsing the message string. An optional {@link cause} is supported
 * for chaining onto an underlying transport or upstream error.
 */

export interface SpendwallErrorOptions {
  /** Underlying error that triggered this one (e.g., a UDS transport error). */
  cause?: unknown;
}

export class SpendwallError extends Error {
  override name = "SpendwallError";

  /** Underlying error (if any) — exposed both via standard `Error.cause` and this field. */
  readonly cause?: unknown;

  constructor(message: string, options: SpendwallErrorOptions = {}) {
    // `Error` accepts `cause` in `options` on Node >= 16.9; assigning to the
    // public field as well keeps narrow consumers (that read `.cause`) typed.
    super(message, options.cause === undefined ? undefined : { cause: options.cause });
    if (options.cause !== undefined) this.cause = options.cause;
  }
}

/**
 * Raised when the daemon returns `decision = "blocked"` for a policy check
 * and the caller used `policyCheckStrict` (or the wrapper is in `enforce` mode).
 */
export class BlockedError extends SpendwallError {
  override name = "BlockedError";

  constructor(
    public readonly capId: string,
    public readonly projectedCents: number,
    public readonly limitCents: number,
    options: SpendwallErrorOptions = {},
  ) {
    super(
      `Spendwall blocked by cap '${capId}': projected ${projectedCents}c > limit ${limitCents}c`,
      options,
    );
  }
}

/**
 * Raised when the daemon returns `decision = "approval_required"` and the
 * approval was either denied by an operator or timed out before resolution.
 */
export class ApprovalRequiredError extends SpendwallError {
  override name = "ApprovalRequiredError";

  constructor(
    public readonly approvalCaps: string[],
    public readonly reason: "denied" | "timeout" = "denied",
    options: SpendwallErrorOptions = {},
  ) {
    super(
      `Spendwall approval ${reason} for caps=${JSON.stringify(approvalCaps)}`,
      options,
    );
  }
}

/**
 * Raised when the daemon's reported API version is incompatible with
 * the SDK's expected wire version.
 */
export class SpendwallVersionMismatch extends SpendwallError {
  override name = "SpendwallVersionMismatch";

  constructor(
    public readonly daemonVersion: string,
    public readonly clientExpected: string,
    options: SpendwallErrorOptions = {},
  ) {
    super(
      `Spendwall daemon version mismatch: daemon=${daemonVersion} client_expected=${clientExpected}`,
      options,
    );
  }
}

/** Raised when no healthy daemon is reachable and auto-spawn is not enabled. */
export class DaemonNotRunningError extends SpendwallError {
  override name = "DaemonNotRunningError";

  constructor(options: SpendwallErrorOptions = {}) {
    super(
      "Spendwall daemon not running and auto-spawn is disabled — run `spendwall start`, or re-enable auto-spawn (unset SPENDWALL_AUTOSPAWN)",
      options,
    );
  }
}

/** Raised when auto-spawn could not produce a healthy daemon. */
export class DaemonSpawnError extends SpendwallError {
  override name = "DaemonSpawnError";
}
