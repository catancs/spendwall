import { useEffect, useState } from "react";
import { fetchRecent, type SpendEventRow } from "./api";
import { connectEvents } from "./ws";

function usd(cents: number | null): string {
  return cents == null ? "—" : `$${(cents / 100).toFixed(2)}`;
}

function shortTime(ts: string): string {
  const ms = Date.parse(ts);
  return Number.isNaN(ms) ? ts : new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function decisionBadge(decision: string) {
  const cls =
    decision === "blocked" ? "badge badge-bad" : decision === "require_approval" ? "badge badge-warn" : "badge badge-neutral";
  return <span className={cls}>{decision.replace("_", " ")}</span>;
}

export function Activity() {
  const [rows, setRows] = useState<SpendEventRow[]>([]);

  const refresh = () => {
    fetchRecent(1440).then(setRows);
  };

  useEffect(() => {
    refresh();
    const disconnect = connectEvents((ev) => {
      if (ev.kind === "spend_observed" || ev.kind.startsWith("approval_")) refresh();
    });
    return disconnect;
  }, []);

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Gated activity
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
        <span className="meta">blocked &amp; approval-gated · last 24h</span>
      </div>
      {rows.length === 0 ? (
        <p className="empty">No blocked or approval-gated spends.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>Time</th>
              <th>Agent</th>
              <th>Provider</th>
              <th>Decision</th>
              <th className="num">Est.</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id}>
                <td className="muted nowrap">{shortTime(r.ts)}</td>
                <td>{r.agent_id}</td>
                <td className="muted">{r.provider}</td>
                <td>{decisionBadge(r.decision)}</td>
                <td className="num">{usd(r.estimated_cost_cents)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
