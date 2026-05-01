export async function fetchAuthCheck(): Promise<{ mode: string; csrf_token: string }> {
  const r = await fetch("/api/auth/check");
  return r.json();
}

export async function fetchPeriodTotal(sinceMinutes: number): Promise<number> {
  const r = await fetch(`/api/spend/period_total?since_minutes=${sinceMinutes}`);
  const j = await r.json();
  return j.total_cents ?? 0;
}
