import { useEffect, useState } from "react";
import {
  fetchApprovals,
  resolveApproval,
  type Approval,
  type Grant,
  type ScopePredicate,
} from "./api";
import { connectEvents } from "./ws";

function scopeLabel(p: ScopePredicate): string {
  const parts = [p.provider ?? "any provider", p.model_glob ?? "any model"];
  return parts.join(" / ");
}

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

function minutesLeft(expiresAt: string): number {
  // Guard against an unparseable date: Math.max(0, NaN) is NaN, not 0, so a
  // malformed expires_at would otherwise render "Expires in NaN min".
  const ms = Date.parse(expiresAt);
  return Number.isNaN(ms) ? 0 : Math.max(0, Math.round((ms - Date.now()) / 60000));
}

const STATUS_COLOR: Record<Grant["status"], string> = {
  granted: "#1a7f37",
  consumed: "#666",
  expired: "#b35900",
};

export function Approvals() {
  const [rows, setRows] = useState<Approval[]>([]);
  const [grants, setGrants] = useState<Grant[]>([]);

  const refresh = () => {
    fetchApprovals().then(({ rows, grants }) => {
      setRows(rows);
      setGrants(grants);
    });
  };

  useEffect(() => {
    refresh();
    const disconnect = connectEvents((ev) => {
      if (ev.kind === "approval_created" || ev.kind === "approval_resolved") {
        refresh();
      } else if (ev.kind === "approval_consumed") {
        // Decrement in place; refetch only on exhaustion (status flip).
        setGrants((gs) =>
          gs.map((g) =>
            g.id === ev.approval_id ? { ...g, remaining_cents: ev.remaining_cents } : g,
          ),
        );
        if (ev.remaining_cents <= 0) refresh();
      }
    });
    return disconnect;
  }, []);

  const act = async (id: string, action: "granted" | "denied") => {
    setRows((rs) => rs.filter((r) => r.id !== id)); // optimistic remove
    try {
      await resolveApproval(id, action);
    } catch {
      refresh();
      return;
    }
    refresh();
  };

  return (
    <>
      <section style={{ marginTop: 24 }}>
        <h2>Pending approvals{rows.length > 0 ? ` (${rows.length})` : ""}</h2>
        {rows.length === 0 ? (
          <p style={{ color: "#666" }}>No pending approvals.</p>
        ) : (
          <ul style={{ listStyle: "none", padding: 0 }}>
            {rows.map((r) => (
              <li
                key={r.id}
                style={{ border: "1px solid #ddd", borderRadius: 8, padding: 12, marginBottom: 8 }}
              >
                <div>
                  <strong>{r.agent_id}</strong> — {r.requested_action}
                </div>
                <div>
                  Budget: <strong>{usd(r.estimated_cost_cents)}</strong> · Scope:{" "}
                  {scopeLabel(r.scope_predicate)} · Valid{" "}
                  {Math.round(r.valid_for_seconds / 60)} min after approval
                </div>
                {r.justification && <div style={{ color: "#444" }}>{r.justification}</div>}
                <div style={{ marginTop: 8, display: "flex", gap: 8 }}>
                  <button onClick={() => act(r.id, "granted")}>Approve</button>
                  <button onClick={() => act(r.id, "denied")}>Deny</button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
      <section style={{ marginTop: 24 }}>
        <h2>Active grants</h2>
        {grants.length === 0 ? (
          <p style={{ color: "#666" }}>No grants.</p>
        ) : (
          <ul style={{ listStyle: "none", padding: 0 }}>
            {grants.map((g) => (
              <li
                key={g.id}
                style={{ border: "1px solid #ddd", borderRadius: 8, padding: 12, marginBottom: 8 }}
              >
                <div>
                  <strong>{g.agent_id}</strong> — {g.requested_action}{" "}
                  <span style={{ color: STATUS_COLOR[g.status], fontWeight: 600 }}>
                    [{g.status}]
                  </span>
                </div>
                <div>
                  {g.status === "granted" ? (
                    <>
                      Remaining: <strong>{usd(g.remaining_cents ?? 0)}</strong> of{" "}
                      {usd(g.estimated_cost_cents)} · Scope: {scopeLabel(g.scope_predicate)} ·
                      Expires in {minutesLeft(g.expires_at)} min
                    </>
                  ) : (
                    <>
                      {usd(g.estimated_cost_cents)} · Scope: {scopeLabel(g.scope_predicate)}
                    </>
                  )}
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}
