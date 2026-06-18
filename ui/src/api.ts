export async function fetchAuthCheck(): Promise<{ mode: string; csrf_token: string }> {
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

export interface CapRow {
  id: string;
  period: string; // humanized: "1h" | "1d" | "7d" | "30d"
  limit_cents: number;
  action: "alert" | "block" | "require_approval";
  scope: ScopePredicate;
}

export async function fetchCaps(): Promise<CapRow[]> {
  const r = await fetch("/api/caps");
  const j = await r.json();
  return (j.rows ?? []) as CapRow[];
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
