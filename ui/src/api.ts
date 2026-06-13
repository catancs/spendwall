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
