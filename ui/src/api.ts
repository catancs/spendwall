// `role` is the current session user's global RBAC role (Tier 2): "admin" |
// "member" | "viewer", or null in Open mode / when not logged in. The SPA uses
// it for defense-in-depth gating only — the server is the real enforcement.
// `sso_enabled` reflects whether OIDC SSO is configured, so the login screen
// can offer a "Sign in with SSO" button (Tier 2 §7/§8).
export async function fetchAuthCheck(): Promise<{
  mode: string;
  role: string | null;
  sso_enabled?: boolean;
  csrf_token: string;
}> {
  const r = await fetch("/api/auth/check");
  return r.json();
}

export async function fetchPeriodTotal(sinceMinutes: number): Promise<number> {
  const r = await fetch(`/api/spend/period_total?since_minutes=${sinceMinutes}`);
  const j = await r.json();
  return j.total_cents ?? 0;
}

export interface ScopePredicate {
  agent_id?: string;
  provider?: string;
  model_glob?: string;
  app?: string;
  key_id?: string;
  tags?: Record<string, string>;
}

export interface Approval {
  id: string;
  created_at: string;
  agent_id: string;
  requested_action: string;
  estimated_cost_cents: number;
  justification: string | null;
  expires_at: string;
  scope_predicate: ScopePredicate;
  valid_for_seconds: number;
}

export interface Grant {
  id: string;
  agent_id: string;
  requested_action: string;
  scope_predicate: ScopePredicate;
  estimated_cost_cents: number;
  remaining_cents: number | null;
  expires_at: string;
  status: "granted" | "consumed" | "expired";
}

export interface ApprovalsResponse {
  rows: Approval[];
  grants: Grant[];
}

export async function fetchApprovals(): Promise<ApprovalsResponse> {
  const r = await fetch("/api/approvals");
  const j = await r.json();
  return { rows: j.rows ?? [], grants: j.grants ?? [] };
}

/// One row of GET /api/anomalies, mirroring crates/audit DetectionRow.
/// `kind` here is the detector kind ("event_cost" | "daily_spend"), which is
/// also the column name in the DB. (On the WS wire the same value is exposed
/// as `anomaly_kind` — see ws.ts.)
export interface Detection {
  id: string;
  ts: string;
  agent_id: string;
  kind: "event_cost" | "daily_spend";
  severity: "info" | "warning" | "critical";
  observed_cents: number;
  baseline_mean_cents: number;
  z_score: number;
  message: string;
}

export async function fetchAnomalies(): Promise<Detection[]> {
  const r = await fetch("/api/anomalies");
  const j = await r.json();
  return Array.isArray(j) ? j : [];
}

export interface PerAgentRow {
  agent_id: string;
  cost_cents: number;
}

export interface PerAppRow {
  app: string;
  cost_cents: number;
}

export interface SeriesPoint {
  bucket: string; // RFC3339 hour start, e.g. "2026-06-17T11:00:00Z"
  cost_cents: number;
}

/// One row of GET /api/spend/recent — a non-allowed (blocked / approval-required)
/// spend event. Mirrors crates/audit EventRow.
export interface SpendEventRow {
  id: string;
  ts: string;
  agent_id: string;
  provider: string;
  decision: string;
  estimated_cost_cents: number;
  actual_cost_cents: number | null;
  outcome: string;
}

async function fetchRows<T>(path: string): Promise<T[]> {
  const r = await fetch(path);
  const j = await r.json();
  return (j.rows ?? []) as T[];
}

export function fetchPerAgent(sinceMinutes: number): Promise<PerAgentRow[]> {
  return fetchRows<PerAgentRow>(`/api/spend/per_agent?since_minutes=${sinceMinutes}`);
}

export function fetchPerApp(sinceMinutes: number): Promise<PerAppRow[]> {
  return fetchRows<PerAppRow>(`/api/spend/per_app?since_minutes=${sinceMinutes}`);
}

export interface PerModelRow {
  model: string; // "(unknown)" rolls up rows with no resolved model
  cost_cents: number;
}

export interface PerProviderRow {
  provider: string;
  cost_cents: number;
}

/// One row of GET /api/spend/by_key. Attribution comes from `tags.key_id`
/// (there is no key_id column); rows without that tag fold into
/// "(unattributed)". See the route doc in crates/panel routes.rs.
export interface PerKeyRow {
  key_id: string;
  cost_cents: number;
}

export function fetchPerModel(sinceMinutes: number): Promise<PerModelRow[]> {
  return fetchRows<PerModelRow>(`/api/spend/by_model?since_minutes=${sinceMinutes}`);
}

export function fetchPerProvider(sinceMinutes: number): Promise<PerProviderRow[]> {
  return fetchRows<PerProviderRow>(`/api/spend/by_provider?since_minutes=${sinceMinutes}`);
}

export function fetchPerKey(sinceMinutes: number): Promise<PerKeyRow[]> {
  return fetchRows<PerKeyRow>(`/api/spend/by_key?since_minutes=${sinceMinutes}`);
}

/// GET /api/spend/outcomes — success/error-rate analytics over the window.
/// `failures` is the per-outcome breakdown of every non-success outcome,
/// descending by count (the "top failure reasons").
export interface OutcomeStats {
  total: number;
  success: number;
  blocked: number;
  failures: { outcome: string; count: number }[];
}

export async function fetchOutcomes(sinceMinutes: number): Promise<OutcomeStats> {
  const r = await fetch(`/api/spend/outcomes?since_minutes=${sinceMinutes}`);
  const j = await r.json();
  return {
    total: j.total ?? 0,
    success: j.success ?? 0,
    blocked: j.blocked ?? 0,
    failures: j.failures ?? [],
  };
}

/// GET /api/spend/latency — TTFT + total-latency percentiles over the window.
/// Content-free: counts + millisecond numbers only. Percentiles are null when
/// no row in the window carried the relevant timing (e.g. ttft_* is null when
/// there were no streaming requests; the buffered/non-streaming path records
/// total latency only).
export interface LatencyPercentiles {
  total_count: number;
  total_p50_ms: number | null;
  total_p90_ms: number | null;
  total_p99_ms: number | null;
  ttft_count: number;
  ttft_p50_ms: number | null;
  ttft_p90_ms: number | null;
  ttft_p99_ms: number | null;
}

export async function fetchLatency(sinceMinutes: number): Promise<LatencyPercentiles> {
  const r = await fetch(`/api/spend/latency?since_minutes=${sinceMinutes}`);
  const j = await r.json();
  return {
    total_count: j.total_count ?? 0,
    total_p50_ms: j.total_p50_ms ?? null,
    total_p90_ms: j.total_p90_ms ?? null,
    total_p99_ms: j.total_p99_ms ?? null,
    ttft_count: j.ttft_count ?? 0,
    ttft_p50_ms: j.ttft_p50_ms ?? null,
    ttft_p90_ms: j.ttft_p90_ms ?? null,
    ttft_p99_ms: j.ttft_p99_ms ?? null,
  };
}

/// Build the CSV-export URL for a time window. It is a plain GET (session-gated
/// like the other read routes), so a normal navigation/anchor download works —
/// no CSRF header needed for a read.
export function exportCsvUrl(sinceMinutes: number): string {
  return `/api/spend/export.csv?since_minutes=${sinceMinutes}`;
}

export function fetchSeries(sinceMinutes: number): Promise<SeriesPoint[]> {
  return fetchRows<SeriesPoint>(`/api/spend/series?since_minutes=${sinceMinutes}`);
}

export function fetchRecent(sinceMinutes: number): Promise<SpendEventRow[]> {
  return fetchRows<SpendEventRow>(`/api/spend/recent?since_minutes=${sinceMinutes}`);
}

export interface EventFilters {
  agent?: string;
  app?: string;
  tagKey?: string;
  tagValue?: string;
  sinceMinutes: number;
}

/** GET /api/spend/events — per-request rows narrowed by the given filters.
 *  Empty filter strings are omitted; a tag needs both key and value to apply. */
export function fetchEvents(f: EventFilters): Promise<SpendEventRow[]> {
  const p = new URLSearchParams({ since_minutes: String(f.sinceMinutes) });
  if (f.agent) p.set("agent", f.agent);
  if (f.app) p.set("app", f.app);
  if (f.tagKey && f.tagValue) {
    p.set("tag_key", f.tagKey);
    p.set("tag_value", f.tagValue);
  }
  return fetchRows<SpendEventRow>(`/api/spend/events?${p}`);
}

/** Calendar reset mode for a cap. `rolling` (default) keeps the trailing
 *  `[now - period, now]` window; the others reset on UTC calendar boundaries. */
export type BudgetReset = "rolling" | "daily" | "weekly" | "monthly";

export interface CapRow {
  id: string;
  period: string; // humanized: "1h" | "1d" | "7d" | "30d"
  limit_cents: number;
  action: "alert" | "block" | "require_approval";
  scope: ScopePredicate;
  /** Optional on write (omitted ⇒ rolling); always present on read snapshots. */
  reset?: BudgetReset;
}

export async function fetchCaps(): Promise<CapRow[]> {
  const r = await fetch("/api/caps");
  const j = await r.json();
  return (j.rows ?? []) as CapRow[];
}

export interface ForecastRow {
  id: string;
  period: string;
  limit_cents: number;
  used_cents: number;
  remaining_cents: number;
  pct_used: number;
  rate_cents_per_day: number;
  eta_to_breach_secs: number | null;
  status: "over" | "at_risk" | "on_track";
}

export function fetchForecast(): Promise<ForecastRow[]> {
  return fetchRows<ForecastRow>("/api/forecast"); // fetchRows already returns j.rows
}

/** Add or replace a cap (matched by id). Throws with the server detail on 400. */
export async function saveCap(cap: CapRow): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/caps", {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify(cap),
  });
  if (!r.ok) {
    const detail = await r.json().then((j) => j.detail).catch(() => r.statusText);
    throw new Error(detail || `save failed: ${r.status}`);
  }
}

export async function deleteCap(id: string): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/caps/${encodeURIComponent(id)}`, {
    method: "DELETE",
    headers: { "x-csrf-token": csrf_token },
  });
  if (!r.ok) throw new Error(`delete failed: ${r.status}`);
}

/* ---- Rate limits (read-only) --------------------------------------- */

/** One request/token rate-limit rule from ratelimits.toml. Read-only in the
 *  panel: rules are edited on disk and hot-reloaded by the daemon. */
export interface RateLimitRow {
  id: string;
  scope: ScopePredicate;
  window_secs: number;
  max_requests?: number;
  max_tokens?: number;
}

export function fetchRateLimits(): Promise<RateLimitRow[]> {
  return fetchRows<RateLimitRow>("/api/ratelimits"); // fetchRows returns j.rows
}

/* ---- Virtual keys --------------------------------------------------- */

/** Non-secret view of a virtual key as returned by GET /api/keys.
 *  The token is never included here — it is shown only once at creation. */
export interface KeyRow {
  id: string;
  scope: ScopePredicate;
  budget: { period: string; limit_cents: number; action: string } | null;
  created_at: string | null;
  expires_at: string | null;
  revoked_at: string | null;
  status: "active" | "revoked" | "expired";
}

/** Body for POST /api/keys. Scope, budget and expiry are all optional. */
export interface KeyCreate {
  id: string;
  scope?: ScopePredicate;
  budget?: { period: string; limit_cents: number; action: string };
  expires_at?: string;
}

export async function fetchKeys(): Promise<KeyRow[]> {
  const r = await fetch("/api/keys");
  const j = await r.json();
  return (j.rows ?? []) as KeyRow[];
}

/** Create a virtual key. Returns the secret token, which is shown ONCE and
 *  never returned again. Throws with the server detail on 400. */
export async function createKey(body: KeyCreate): Promise<{ id: string; token: string }> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/keys", {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify(body),
  });
  if (!r.ok) {
    const detail = await r.json().then((j) => j.detail).catch(() => r.statusText);
    throw new Error(detail || `create failed: ${r.status}`);
  }
  return (await r.json()) as { id: string; token: string };
}

export async function revokeKey(id: string): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/keys/${encodeURIComponent(id)}`, {
    method: "DELETE",
    headers: { "x-csrf-token": csrf_token },
  });
  if (!r.ok) throw new Error(`revoke failed: ${r.status}`);
}

export interface KillSwitchState {
  global: boolean;
  agents: { agent_id: string; stopped: boolean }[];
}

export async function fetchKillSwitch(): Promise<KillSwitchState> {
  const r = await fetch("/api/kill_switch");
  const j = await r.json();
  return { global: !!j.global, agents: j.agents ?? [] };
}

export async function postKillSwitch(scope: string, on: boolean, reason = ""): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/kill_switch", {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify({ scope, on, reason }),
  });
  if (!r.ok) throw new Error(`kill_switch failed: ${r.status}`);
}

export async function resolveApproval(
  id: string,
  action: "granted" | "denied",
  reason?: string,
): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/approvals/${encodeURIComponent(id)}/resolve`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify({ action, reason }),
  });
  if (!r.ok) {
    throw new Error(`resolve failed: ${r.status}`);
  }
}

/* ---- Settings: alert channels --------------------------------------- */

/** Non-secret view of the email channel as returned by GET /api/config/alerts.
 *  Secrets are never returned — only the `has_smtp_pass` boolean. */
export interface EmailView {
  from: string;
  to: string[];
  smtp_host: string;
  smtp_port: number;
  smtp_user: string | null;
  has_smtp_pass: boolean;
}

/** GET /api/config/alerts shape. Slack/webhook URL presence are booleans only. */
export interface AlertsView {
  has_slack_webhook: boolean;
  has_webhook_url: boolean;
  email: EmailView | null;
}

/** Email block for the PUT body. Omit `smtp_pass` to keep the existing one. */
export interface EmailUpdate {
  from: string;
  to: string[];
  smtp_host: string;
  smtp_port: number;
  smtp_user?: string | null;
  smtp_pass?: string;
}

/** PUT /api/config/alerts body. Omitted keys keep their existing value:
 *  omit `slack_webhook`/`webhook_url` to keep the current value; omit `email`
 *  to keep the current email channel. */
export interface AlertsUpdate {
  slack_webhook?: string;
  webhook_url?: string;
  email?: EmailUpdate;
}

export interface TestAlertResult {
  ok: boolean;
  detail: string;
}

export async function fetchAlerts(): Promise<AlertsView> {
  const r = await fetch("/api/config/alerts");
  const j = await r.json();
  return {
    has_slack_webhook: !!j.has_slack_webhook,
    has_webhook_url: !!j.has_webhook_url,
    email: j.email ?? null,
  };
}

export async function saveAlerts(update: AlertsUpdate): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/config/alerts", {
    method: "PUT",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify(update),
  });
  if (!r.ok) {
    const detail = await r.json().then((j) => j.detail).catch(() => r.statusText);
    throw new Error(detail || `save failed: ${r.status}`);
  }
}

export async function testAlert(): Promise<TestAlertResult> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/alerts/test", {
    method: "POST",
    headers: { "x-csrf-token": csrf_token },
  });
  const j = await r.json().catch(() => ({}));
  return { ok: !!j.ok, detail: j.detail ?? (r.ok ? "" : `test failed: ${r.status}`) };
}

/* ---- Settings: app labels ------------------------------------------- */

/** Flat map of exec-substring → display label. */
export type LabelMap = Record<string, string>;

export async function fetchLabels(): Promise<LabelMap> {
  const r = await fetch("/api/labels");
  const j = await r.json();
  return (j.rows ?? {}) as LabelMap;
}

export async function saveLabels(map: LabelMap): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/labels", {
    method: "PUT",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify(map),
  });
  if (!r.ok) {
    const detail = await r.json().then((j) => j.detail).catch(() => r.statusText);
    throw new Error(detail || `save failed: ${r.status}`);
  }
}

/* ---- Gateway: pools / routing / response cache ---------------------- */

/** A single upstream backing a pool. `weight` drives weighted load-balancing;
 *  `headers` are extra request headers (e.g. an upstream-specific auth key). */
export interface Member {
  base_url: string;
  weight: number;
  headers?: Record<string, string>;
}

/** Per-pool circuit-breaker health probing. When `active`, the gateway probes
 *  `probe_path` every `interval_secs`; after `fail_threshold` failures a member
 *  opens (is taken out of rotation) for `open_secs` before a half-open retry. */
export interface HealthCfg {
  active: boolean;
  probe_path: string;
  interval_secs: number;
  fail_threshold: number;
  open_secs: number;
}

/** A named upstream pool. `wire` is the request/response dialect spoken to its
 *  members; `cache` toggles the shared response cache for traffic on this pool. */
export interface Pool {
  name: string;
  wire: "anthropic" | "openai";
  cache: boolean;
  /** Wire key is singular `member` (serde rename ↔ TOML `[[pool.member]]`). */
  member: Member[];
  health: HealthCfg;
}

/** A routing match predicate. An empty match (no fields) matches everything. */
export interface Match {
  model?: string;
  agent?: string;
  tag?: Record<string, string>;
}

/** An ordered routing rule: first matching rule wins, dispatching to `pool`. */
export interface Rule {
  match: Match;
  pool: string;
}

/** Response-cache sizing. `max_entries` is an LRU bound; `ttl_secs` the per-entry life. */
export interface CacheCfg {
  max_entries: number;
  ttl_secs: number;
}

/** The full gateway config — the body of PUT /api/gateway (a full replace).
 *  NOTE: wire keys are SINGULAR (`pool`/`rule`, and `member` inside a pool).
 *  The Rust `GatewayConfig` serializes its Vec fields with serde `rename` so the
 *  JSON matches the operator-edited gateway.toml array-of-tables (`[[pool]]`,
 *  `[[rule]]`, `[[pool.member]]`). Do NOT "fix" these to plural — GET would
 *  return undefined and PUT would silently drop them. (Runtime `PoolStatus`
 *  below is a separate DTO and intentionally uses plural `members`.) */
export interface GatewayConfig {
  pool: Pool[];
  rule: Rule[];
  cache: CacheCfg;
}

/** Live circuit-breaker state for one member, keyed off `base_url`. */
export interface MemberStatus {
  base_url: string;
  weight: number;
  state: "closed" | "open" | "half_open";
}

/** Live per-pool status snapshot (members + their breaker states). */
export interface PoolStatus {
  name: string;
  wire: string;
  members: MemberStatus[];
}

/** Response-cache runtime counters; null when caching is disabled. */
export interface CacheStats {
  entries: number;
  hits: number;
  misses: number;
  hit_rate: number;
}

/** GET /api/gateway — the config plus live pool/cache telemetry. */
export interface GatewayView {
  config: GatewayConfig;
  pools_status: PoolStatus[];
  cache_stats: CacheStats | null;
}

export async function fetchGateway(): Promise<GatewayView> {
  const r = await fetch("/api/gateway");
  const j = await r.json();
  return {
    config: j.config ?? { pool: [], rule: [], cache: { max_entries: 0, ttl_secs: 0 } },
    pools_status: j.pools_status ?? [],
    cache_stats: j.cache_stats ?? null,
  };
}

/** Replace the whole gateway config. Throws with the server message on 400. */
export async function saveGateway(config: GatewayConfig): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/gateway", {
    method: "PUT",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify(config),
  });
  if (!r.ok) {
    // The gateway route surfaces validation failures as { error: string };
    // fall back to { detail } (the convention other routes use) then statusText.
    const msg = await r
      .json()
      .then((j) => j.error ?? j.detail)
      .catch(() => r.statusText);
    throw new Error(msg || `save failed: ${r.status}`);
  }
}

// ── Teams (Tier 2 Phase 2A, admin only) ───────────────────────────────────────

export interface TeamRow {
  id: number;
  name: string;
}

export interface AgentAssignmentRow {
  agent_id: string;
  team_id: number;
}

export async function fetchTeams(): Promise<TeamRow[]> {
  return fetchRows<TeamRow>("/api/teams");
}

export async function createTeam(name: string): Promise<TeamRow> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/teams", {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify({ name }),
  });
  if (!r.ok) {
    const detail = await r.json().then((j) => j.error).catch(() => r.statusText);
    throw new Error(detail || `create failed: ${r.status}`);
  }
  return r.json();
}

export async function deleteTeam(id: number): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/teams/${id}`, {
    method: "DELETE",
    headers: { "x-csrf-token": csrf_token },
  });
  if (!r.ok) throw new Error(`delete failed: ${r.status}`);
}

export async function addTeamMember(teamId: number, userId: number): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/teams/${teamId}/members`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify({ user_id: userId }),
  });
  if (!r.ok) throw new Error(`add member failed: ${r.status}`);
}

export async function removeTeamMember(teamId: number, userId: number): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/teams/${teamId}/members/${userId}`, {
    method: "DELETE",
    headers: { "x-csrf-token": csrf_token },
  });
  if (!r.ok) throw new Error(`remove member failed: ${r.status}`);
}

export async function fetchAgentAssignments(): Promise<AgentAssignmentRow[]> {
  return fetchRows<AgentAssignmentRow>("/api/agent_assignments");
}

export async function assignAgent(agentId: string, teamId: number): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch("/api/agent_assignments", {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify({ agent_id: agentId, team_id: teamId }),
  });
  if (!r.ok) throw new Error(`assign failed: ${r.status}`);
}

export async function unassignAgent(agentId: string): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/agent_assignments/${encodeURIComponent(agentId)}`, {
    method: "DELETE",
    headers: { "x-csrf-token": csrf_token },
  });
  if (!r.ok) throw new Error(`unassign failed: ${r.status}`);
}

// ── Users (Tier 2, admin only) ────────────────────────────────────────────────

export type UserRole = "admin" | "member" | "viewer";

export interface UserRow {
  username: string;
  role: UserRole;
  /** True for users provisioned by an external IdP (OIDC) — no password. */
  external: boolean;
}

export async function fetchUsers(): Promise<UserRow[]> {
  return fetchRows<UserRow>("/api/users");
}

export async function setUserRole(username: string, role: UserRole): Promise<void> {
  const { csrf_token } = await fetchAuthCheck();
  const r = await fetch(`/api/users/${encodeURIComponent(username)}/role`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-csrf-token": csrf_token },
    body: JSON.stringify({ role }),
  });
  if (!r.ok) {
    const detail = await r.json().then((j) => j.detail || j.error).catch(() => r.statusText);
    throw new Error(detail || `set role failed: ${r.status}`);
  }
}
