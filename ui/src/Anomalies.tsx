import { useEffect, useState } from "react";
import { fetchAnomalies, type Detection } from "./api";
import { connectEvents } from "./ws";

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

function shortTime(ts: string): string {
  const ms = Date.parse(ts);
  return Number.isNaN(ms) ? ts : new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

const SEVERITY_CLASS: Record<Detection["severity"], string> = {
  info: "badge badge-info",
  warning: "badge badge-warn",
  critical: "badge badge-bad",
};

export function Anomalies() {
  const [rows, setRows] = useState<Detection[]>([]);

  const refresh = () => {
    fetchAnomalies().then(setRows);
  };

  useEffect(() => {
    refresh();
    const disconnect = connectEvents((ev) => {
      if (ev.kind === "anomaly_detected") refresh();
    });
    return disconnect;
  }, []);

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Anomalies
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
        <span className="meta">statistical spend spikes</span>
      </div>
      {rows.length === 0 ? (
        <p className="empty">No anomalies detected.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>Time</th>
              <th>Agent</th>
              <th>Kind</th>
              <th>Severity</th>
              <th className="num">Observed</th>
              <th>Detail</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id}>
                <td className="muted nowrap">{shortTime(r.ts)}</td>
                <td>{r.agent_id}</td>
                <td className="muted">{r.kind.replace("_", " ")}</td>
                <td>
                  <span className={SEVERITY_CLASS[r.severity]}>{r.severity}</span>
                </td>
                <td className="num">{usd(r.observed_cents)}</td>
                <td className="muted">{r.message}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
