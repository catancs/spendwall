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
  return [p.provider ?? "any provider", p.model_glob ?? "any model"].join(" / ");
}

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

function minutesLeft(expiresAt: string): number {
  const ms = Date.parse(expiresAt);
  return Number.isNaN(ms) ? 0 : Math.max(0, Math.round((ms - Date.now()) / 60000));
}

const STATUS_CLASS: Record<Grant["status"], string> = {
  granted: "badge badge-good",
  consumed: "badge badge-neutral",
  expired: "badge badge-warn",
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
        setGrants((gs) =>
          gs.map((g) => (g.id === ev.approval_id ? { ...g, remaining_cents: ev.remaining_cents } : g)),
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
    <div className="card flush">
      <div className="card-h">
        <h2>
          Pending approvals
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
        <span className="meta">human-in-the-loop</span>
      </div>

      {rows.length === 0 ? (
        <p className="empty">No pending approvals.</p>
      ) : (
        rows.map((r) => (
          <div className="item" key={r.id}>
            <div className="item-top">
              <span className="item-agent">{r.agent_id}</span>
              <span className="item-action">{r.requested_action}</span>
            </div>
            <div className="chips">
              <span className="chip">
                budget <b>{usd(r.estimated_cost_cents)}</b>
              </span>
              <span className="chip">scope {scopeLabel(r.scope_predicate)}</span>
              <span className="chip">
                valid <b>{Math.round(r.valid_for_seconds / 60)} min</b> after approval
              </span>
            </div>
            {r.justification && <div className="item-note">{r.justification}</div>}
            <div className="item-actions">
              <button className="btn btn-primary" onClick={() => act(r.id, "granted")}>
                Approve
              </button>
              <button className="btn btn-danger" onClick={() => act(r.id, "denied")}>
                Deny
              </button>
            </div>
          </div>
        ))
      )}

      {grants.length > 0 && (
        <>
          <h3 className="section-title" style={{ marginTop: 20 }}>
            Active grants
          </h3>
          {grants.map((g) => (
            <div className="item" key={g.id}>
              <div className="item-top">
                <span className="item-agent">{g.agent_id}</span>
                <span className="item-action">{g.requested_action}</span>
                <span className={STATUS_CLASS[g.status]}>{g.status}</span>
              </div>
              <div className="chips">
                {g.status === "granted" ? (
                  <>
                    <span className="chip">
                      remaining <b>{usd(g.remaining_cents ?? 0)}</b> of {usd(g.estimated_cost_cents)}
                    </span>
                    <span className="chip">scope {scopeLabel(g.scope_predicate)}</span>
                    <span className="chip">
                      expires in <b>{minutesLeft(g.expires_at)} min</b>
                    </span>
                  </>
                ) : (
                  <>
                    <span className="chip">
                      <b>{usd(g.estimated_cost_cents)}</b>
                    </span>
                    <span className="chip">scope {scopeLabel(g.scope_predicate)}</span>
                  </>
                )}
              </div>
            </div>
          ))}
        </>
      )}
    </div>
  );
}
