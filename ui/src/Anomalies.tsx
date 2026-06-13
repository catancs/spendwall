import { useEffect, useState } from "react";
import { fetchAnomalies, type Detection } from "./api";
import { connectEvents } from "./ws";

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

function shortTime(ts: string): string {
  // Render the wire RFC3339 timestamp in the viewer's locale; fall back to the
  // raw string if it doesn't parse so we never show "Invalid Date".
  const ms = Date.parse(ts);
  return Number.isNaN(ms) ? ts : new Date(ms).toLocaleString();
}

const SEVERITY_COLOR: Record<Detection["severity"], string> = {
  info: "#1a7f37",
  warning: "#b35900",
  critical: "#cf222e",
};

export function Anomalies() {
  const [rows, setRows] = useState<Detection[]>([]);

  const refresh = () => {
    fetchAnomalies().then(setRows);
  };

  useEffect(() => {
    refresh();
    const disconnect = connectEvents((ev) => {
      // The WS frame carries only agent_id/anomaly_kind/severity, not the full
      // detection row (observed_cents, message, ts). Refetch on each live event
      // so the list reflects the newest persisted rows, newest first.
      if (ev.kind === "anomaly_detected") {
        refresh();
      }
    });
    return disconnect;
  }, []);

  return (
    <section style={{ marginTop: 24 }}>
      <h2>Recent anomalies{rows.length > 0 ? ` (${rows.length})` : ""}</h2>
      {rows.length === 0 ? (
        <p style={{ color: "#666" }}>No anomalies detected.</p>
      ) : (
        <table style={{ borderCollapse: "collapse", width: "100%" }}>
          <thead>
            <tr style={{ textAlign: "left", borderBottom: "1px solid #ddd" }}>
              <th style={{ padding: "6px 8px" }}>Time</th>
              <th style={{ padding: "6px 8px" }}>Agent</th>
              <th style={{ padding: "6px 8px" }}>Kind</th>
              <th style={{ padding: "6px 8px" }}>Severity</th>
              <th style={{ padding: "6px 8px", textAlign: "right" }}>Observed</th>
              <th style={{ padding: "6px 8px" }}>Detail</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id} style={{ borderBottom: "1px solid #f0f0f0" }}>
                <td style={{ padding: "6px 8px", whiteSpace: "nowrap" }}>{shortTime(r.ts)}</td>
                <td style={{ padding: "6px 8px" }}>{r.agent_id}</td>
                <td style={{ padding: "6px 8px" }}>{r.kind}</td>
                <td
                  style={{
                    padding: "6px 8px",
                    color: SEVERITY_COLOR[r.severity],
                    fontWeight: 600,
                  }}
                >
                  {r.severity}
                </td>
                <td style={{ padding: "6px 8px", textAlign: "right" }}>{usd(r.observed_cents)}</td>
                <td style={{ padding: "6px 8px", color: "#444" }}>{r.message}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}
