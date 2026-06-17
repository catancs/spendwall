/**
 * `SpendwallClient` — UDS HTTP client for the local `spendwalld` daemon.
 *
 * Uses Node's built-in `http.request({ socketPath })` to speak HTTP over
 * the daemon's Unix domain socket at `~/.spendwall/spendwall.sock` (or
 * `SPENDWALL_SOCKET`). Bearer tokens look like `swk_<base64url>`.
 *
 * Default behavior is *fail-open*: transport errors and timeouts during
 * `policyCheck` and `observe` resolve to a synthetic `allowed` decision
 * (or a swallowed observe) so misconfigured daemons cannot brick callers.
 * `policyCheckStrict` still raises on `blocked` / `approval_required`
 * decisions returned by a healthy daemon.
 */

import { request as httpRequest, type IncomingMessage } from "node:http";
import {
  ApprovalRequiredError,
  BlockedError,
  DaemonNotRunningError,
  SpendwallError,
} from "./errors.js";
import { resolveSocketPath, resolveToken, warnNoTokenOnce } from "./discovery.js";
import { ensureDaemon, envAutoSpawn, type EnsureDaemonResult } from "./lifecycle.js";

/** Arguments to {@link SpendwallClient.policyCheck}. */
export interface PolicyCheckArgs {
  agentId: string;
  provider: string;
  model: string;
  estimatedCostCents: number;
  tags?: Record<string, string>;
}

/** The grant drawn to authorize a check (consume-later enforcement). */
export interface ConsumedApproval {
  approval_id: string;
  consumption_id: string;
  amount_cents: number;
  remaining_cents: number;
}

/** Advisory spend-anomaly metadata on an allowed policy check. Advisory only —
 *  the call was still allowed. Absent when no anomaly was detected. */
export interface AnomalyAdvisory {
  kind: string;          // "cost_outlier"
  z_score: number;
  observed_cents: number;
}

/**
 * Wire-format response for `POST /v1/policy/check`. Field names mirror the
 * daemon's snake_case JSON exactly so they can be passed through to caller
 * telemetry without renaming.
 */
export interface PolicyCheckResponse {
  decision: "allowed" | "blocked" | "approval_required";
  alert_caps?: string[];
  cap_id?: string;
  projected_cents?: number;
  limit_cents?: number;
  approval_caps?: string[];
  /** Present iff a pre-approval grant was consumed to authorize this check. */
  consumed_approval?: ConsumedApproval;
  /** Present iff the daemon flagged this allowed call as an advisory cost outlier. */
  anomaly?: AnomalyAdvisory;
}

/** Construction options for {@link SpendwallClient}. */
export interface SpendwallClientOptions {
  /** Path to the daemon UDS. Defaults to `$SPENDWALL_SOCKET` or `~/.spendwall/spendwall.sock`. */
  socketPath?: string;
  /** Bearer token (`swk_…`). Defaults to `$SPENDWALL_TOKEN`. */
  bearer?: string;
  /** Per-request timeout. Either `timeoutMs` or `timeoutSeconds` may be set; ms wins. */
  timeoutMs?: number;
  timeoutSeconds?: number;
  /** When true (default), transport errors yield synthetic-allowed responses instead of throwing. */
  failOpen?: boolean;
  /** When true, lazily spawn the daemon on the first connection failure
   *  (once per client). Defaults to $SPENDWALL_AUTOSPAWN. */
  autoSpawn?: boolean;
}

interface RawResponse<T> {
  status: number;
  data: T;
}

const DEFAULT_TIMEOUT_MS = 2000;

export class SpendwallClient {
  readonly socketPath: string;
  /** Not `readonly`: re-read after auto-spawn so the retry authenticates (see `req`). */
  bearer?: string;
  readonly timeoutMs: number;
  readonly failOpen: boolean;
  readonly autoSpawn: boolean;
  private ensureAttempted = false;
  private ensureInFlight?: Promise<EnsureDaemonResult>;
  private warnedDaemonDown = false;

  constructor(opts: SpendwallClientOptions = {}) {
    this.socketPath = opts.socketPath ?? resolveSocketPath();
    const bearer = opts.bearer ?? resolveToken();
    if (bearer === undefined) warnNoTokenOnce();
    this.bearer = bearer;
    if (typeof opts.timeoutMs === "number") {
      this.timeoutMs = opts.timeoutMs;
    } else if (typeof opts.timeoutSeconds === "number") {
      this.timeoutMs = Math.max(1, Math.round(opts.timeoutSeconds * 1000));
    } else {
      this.timeoutMs = DEFAULT_TIMEOUT_MS;
    }
    this.failOpen = opts.failOpen ?? true;
    this.autoSpawn = opts.autoSpawn ?? envAutoSpawn();
  }

  private isConnFailure(e: unknown): boolean {
    const code = (e as NodeJS.ErrnoException | undefined)?.code;
    return code === "ECONNREFUSED" || code === "ENOENT";
  }

  /** Warn once per client instance when failing open on a down daemon —
   *  covers raw connection failures and Spendwall-level failures from the
   *  auto-spawn path (e.g. DaemonSpawnError, SpendwallVersionMismatch). */
  private noteDaemonDown(e: unknown): void {
    if (this.warnedDaemonDown) return;
    if (this.isConnFailure(e)) {
      this.warnedDaemonDown = true;
      process.emitWarning(
        "Spendwall daemon unreachable; failing open — run `spendwall start` (auto-spawn is on by default; set SPENDWALL_AUTOSPAWN=0 to disable)",
        "SpendwallWarning",
      );
    } else if (e instanceof SpendwallError) {
      this.warnedDaemonDown = true;
      process.emitWarning(
        `Spendwall daemon unavailable; failing open — ${e.message}`,
        "SpendwallWarning",
      );
    }
  }

  /** Lazy esbuild-style auto-spawn: one ensure attempt per client instance,
   *  triggered by the first connection-level failure, then a single retry.
   *  Concurrent in-flight requests share the same ensure promise so all of
   *  them retry after the single spawn instead of failing raw. */
  private async req<T>(method: string, path: string, body?: unknown): Promise<RawResponse<T>> {
    try {
      return await this.reqOnce<T>(method, path, body);
    } catch (e) {
      if (!this.autoSpawn || !this.isConnFailure(e)) throw e;
      if (!this.ensureAttempted) {
        this.ensureAttempted = true;
        this.ensureInFlight = ensureDaemon({
          autoSpawn: true,
          socketPath: this.socketPath,
        }).finally(() => {
          this.ensureInFlight = undefined;
        });
      }
      // The one ensure attempt already settled: don't retry, surface raw.
      if (!this.ensureInFlight) throw e;
      await this.ensureInFlight;
      // The daemon may have just self-generated its bearer; pick it up so the
      // retry authenticates (it didn't exist when the client was constructed).
      if (this.bearer === undefined) this.bearer = resolveToken();
      return this.reqOnce<T>(method, path, body);
    }
  }

  private reqOnce<T>(method: string, path: string, body?: unknown): Promise<RawResponse<T>> {
    return new Promise<RawResponse<T>>((resolve, reject) => {
      let payload: string | undefined;
      if (body !== undefined && body !== null) {
        try {
          payload = JSON.stringify(body);
        } catch (e) {
          reject(e instanceof Error ? e : new Error(String(e)));
          return;
        }
      }

      const headers: Record<string, string> = { "content-type": "application/json" };
      if (this.bearer) headers["authorization"] = `Bearer ${this.bearer}`;
      if (payload !== undefined) headers["content-length"] = String(Buffer.byteLength(payload));

      const req = httpRequest(
        {
          socketPath: this.socketPath,
          method,
          path,
          headers,
          timeout: this.timeoutMs,
        },
        (res: IncomingMessage) => {
          const chunks: Buffer[] = [];
          res.on("data", (chunk: Buffer) => chunks.push(chunk));
          res.on("end", () => {
            const text = Buffer.concat(chunks).toString("utf8");
            let parsed: T;
            if (!text) {
              parsed = {} as T;
            } else {
              try {
                parsed = JSON.parse(text) as T;
              } catch (e) {
                reject(e instanceof Error ? e : new Error(String(e)));
                return;
              }
            }
            resolve({ status: res.statusCode ?? 0, data: parsed });
          });
          res.on("error", reject);
        },
      );

      req.on("error", reject);
      req.on("timeout", () => {
        req.destroy(new Error("spendwall: request timeout"));
      });

      if (payload !== undefined) req.write(payload);
      req.end();
    });
  }

  /**
   * Ask the daemon whether a call should proceed. Returns the raw decision.
   * Transport errors are swallowed to a synthetic `allowed` when {@link failOpen} is true.
   */
  async policyCheck(args: PolicyCheckArgs): Promise<PolicyCheckResponse> {
    try {
      const { data } = await this.req<PolicyCheckResponse>("POST", "/v1/policy/check", {
        agent_id: args.agentId,
        provider: args.provider,
        model: args.model,
        estimated_cost_cents: args.estimatedCostCents,
        tags: args.tags ?? {},
      });
      return data;
    } catch (e) {
      if (this.failOpen) {
        this.noteDaemonDown(e);
        return { decision: "allowed", alert_caps: [] };
      }
      if (this.isConnFailure(e)) throw new DaemonNotRunningError({ cause: e });
      throw e;
    }
  }

  /**
   * Like {@link policyCheck}, but converts non-`allowed` decisions into
   * thrown {@link BlockedError} / {@link ApprovalRequiredError} instances.
   */
  async policyCheckStrict(args: PolicyCheckArgs): Promise<PolicyCheckResponse> {
    const d = await this.policyCheck(args);
    if (d.decision === "blocked") {
      throw new BlockedError(d.cap_id ?? "?", d.projected_cents ?? 0, d.limit_cents ?? 0);
    }
    if (d.decision === "approval_required") {
      throw new ApprovalRequiredError(d.approval_caps ?? []);
    }
    return d;
  }

  /**
   * Fire-and-forget audit emission. The daemon expects the flattened
   * `AuditEvent` shape — this method does not enforce it; the wrappers do.
   * Errors are swallowed when {@link failOpen} is true.
   */
  async observe(event: Record<string, unknown>): Promise<void> {
    try {
      await this.req<unknown>("POST", "/v1/spend/observe", event);
    } catch (e) {
      if (this.failOpen) {
        this.noteDaemonDown(e);
        return;
      }
      if (this.isConnFailure(e)) throw new DaemonNotRunningError({ cause: e });
      throw e;
    }
  }

  /** Unauthenticated `GET /v1/about`. Throws on transport error regardless of failOpen. */
  async about(): Promise<{ daemon_version: string; api_versions_supported: string[] }> {
    const { data } = await this.req<{ daemon_version: string; api_versions_supported: string[] }>(
      "GET",
      "/v1/about",
    );
    return data;
  }
}
