export async function fetchAuthCheck(): Promise<{ mode: string; csrf_token: string }> {
  const r = await fetch("/api/auth/check");
  return r.json();
}

export async function fetchPeriodTotal(sinceMinutes: number): Promise<number> {
  const r = await fetch(`/api/spend/period_total?since_minutes=${sinceMinutes}`);
  const j = await r.json();
  return j.total_cents ?? 0;
}

export interface Approval {
  id: string;
  created_at: string;
  agent_id: string;
  requested_action: string;
  estimated_cost_cents: number;
  justification: string | null;
  expires_at: string;
}

export async function fetchApprovals(): Promise<Approval[]> {
  const r = await fetch("/api/approvals");
  const j = await r.json();
  return j.rows ?? [];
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
