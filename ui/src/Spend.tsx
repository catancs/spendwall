import { useEffect, useRef, useState } from "react";
import {
  fetchPerAgent,
  fetchPerApp,
  fetchSeries,
  type PerAgentRow,
  type PerAppRow,
  type SeriesPoint,
} from "./api";
import { connectEvents } from "./ws";

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

/** Hourly spend as inline SVG bars — no chart library. Empty data renders nothing. */
function SpendChart({ points }: { points: SeriesPoint[] }) {
  if (points.length === 0) return <p style={{ color: "#666" }}>No spend in the last 24 hours.</p>;
  const w = 640;
  const h = 120;
  const gap = 2;
  const max = Math.max(...points.map((p) => p.cost_cents), 1);
  const barW = Math.max(1, (w - gap * (points.length - 1)) / points.length);
  return (
    <svg width="100%" viewBox={`0 0 ${w} ${h}`} role="img" aria-label="Hourly spend">
      {points.map((p, i) => {
        const bh = (p.cost_cents / max) * (h - 16);
        const hour = p.bucket.slice(11, 13);
        return (
          <rect key={p.bucket} x={i * (barW + gap)} y={h - bh} width={barW} height={bh} fill="#1f6feb">
            <title>{`${hour}:00 — ${usd(p.cost_cents)}`}</title>
          </rect>
        );
      })}
    </svg>
  );
}

function BreakdownTable({
  title,
  label,
  rows,
}: {
  title: string;
  label: string;
  rows: { name: string; cost_cents: number }[];
}) {
  return (
    <div style={{ flex: 1, minWidth: 240 }}>
      <h3 style={{ marginBottom: 8 }}>{title}</h3>
      {rows.length === 0 ? (
        <p style={{ color: "#666" }}>No spend yet.</p>
      ) : (
        <table style={{ borderCollapse: "collapse", width: "100%" }}>
          <thead>
            <tr style={{ textAlign: "left", borderBottom: "1px solid #ddd" }}>
              <th style={{ padding: "6px 8px" }}>{label}</th>
              <th style={{ padding: "6px 8px", textAlign: "right" }}>Spend</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.name} style={{ borderBottom: "1px solid #f0f0f0" }}>
                <td style={{ padding: "6px 8px" }}>{r.name}</td>
                <td style={{ padding: "6px 8px", textAlign: "right" }}>{usd(r.cost_cents)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

export function Spend() {
  const [series, setSeries] = useState<SeriesPoint[]>([]);
  const [agents, setAgents] = useState<PerAgentRow[]>([]);
  const [apps, setApps] = useState<PerAppRow[]>([]);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const refresh = () => {
    fetchSeries(1440).then(setSeries);
    fetchPerAgent(60).then(setAgents);
    fetchPerApp(60).then(setApps);
  };

  useEffect(() => {
    refresh();
    // Debounce: a burst of spend_observed events triggers a single refetch.
    const disconnect = connectEvents((ev) => {
      if (ev.kind !== "spend_observed") return;
      if (timer.current) clearTimeout(timer.current);
      timer.current = setTimeout(refresh, 400);
    });
    return () => {
      disconnect();
      if (timer.current) clearTimeout(timer.current);
    };
  }, []);

  return (
    <section style={{ marginTop: 24 }}>
      <h2>Spend over time (24h)</h2>
      <SpendChart points={series} />
      <div style={{ display: "flex", gap: 24, marginTop: 16, flexWrap: "wrap" }}>
        <BreakdownTable
          title="By agent (60m)"
          label="Agent"
          rows={agents.map((a) => ({ name: a.agent_id, cost_cents: a.cost_cents }))}
        />
        <BreakdownTable
          title="By app (60m)"
          label="App"
          rows={apps.map((a) => ({ name: a.app, cost_cents: a.cost_cents }))}
        />
      </div>
    </section>
  );
}
