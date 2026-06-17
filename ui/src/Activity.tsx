import { useEffect, useState } from "react";
import { fetchRecent, type SpendEventRow } from "./api";
import { connectEvents } from "./ws";

function usd(cents: number | null): string {
  return cents == null ? "—" : `$${(cents / 100).toFixed(2)}`;
}

function shortTime(ts: string): string {
  const ms = Date.parse(ts);
  return Number.isNaN(ms) ? ts : new Date(ms).toLocaleString();
}

const DECISION_COLOR: Record<string, string> = {
  blocked: "#cf222e",
  require_approval: "#b35900",
};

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
    <section style={{ marginTop: 24 }}>
      <h2>Gated activity{rows.length > 0 ? ` (${rows.length})` : ""}</h2>
      {rows.length === 0 ? (
        <p style={{ color: "#666" }}>No blocked or approval-gated spends.</p>
      ) : (
        <table style={{ borderCollapse: "collapse", width: "100%" }}>
          <thead>
            <tr style={{ textAlign: "left", borderBottom: "1px solid #ddd" }}>
              <th style={{ padding: "6px 8px" }}>Time</th>
              <th style={{ padding: "6px 8px" }}>Agent</th>
              <th style={{ padding: "6px 8px" }}>Provider</th>
              <th style={{ padding: "6px 8px" }}>Decision</th>
              <th style={{ padding: "6px 8px", textAlign: "right" }}>Est.</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id} style={{ borderBottom: "1px solid #f0f0f0" }}>
                <td style={{ padding: "6px 8px", whiteSpace: "nowrap" }}>{shortTime(r.ts)}</td>
                <td style={{ padding: "6px 8px" }}>{r.agent_id}</td>
                <td style={{ padding: "6px 8px" }}>{r.provider}</td>
                <td style={{ padding: "6px 8px", color: DECISION_COLOR[r.decision] ?? "#444", fontWeight: 600 }}>
                  {r.decision}
                </td>
                <td style={{ padding: "6px 8px", textAlign: "right" }}>{usd(r.estimated_cost_cents)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}
