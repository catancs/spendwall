import { useEffect, useRef, useState } from "react";
import {
  exportCsvUrl,
  fetchLatency,
  fetchOutcomes,
  fetchPerAgent,
  fetchPerApp,
  fetchPerKey,
  fetchPerModel,
  fetchPerProvider,
  fetchSeries,
  type LatencyPercentiles,
  type OutcomeStats,
  type PerAgentRow,
  type PerAppRow,
  type PerKeyRow,
  type PerModelRow,
  type PerProviderRow,
  type SeriesPoint,
} from "./api";
import { connectEvents } from "./ws";

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

/** Hourly spend as an inline-SVG gradient bar chart — no chart library. */
function SpendChart({ points }: { points: SeriesPoint[] }) {
  if (points.length === 0) return <p className="empty">No spend in the last 24 hours.</p>;
  const w = 1000;
  const h = 180;
  const pad = 18;
  const gap = 6;
  const max = Math.max(...points.map((p) => p.cost_cents), 1);
  const barW = Math.max(2, (w - gap * (points.length - 1)) / points.length);
  return (
    <svg className="chart" viewBox={`0 0 ${w} ${h}`} role="img" aria-label="Hourly spend, last 24 hours">
      <defs>
        <linearGradient id="barFill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#7cb0ff" />
          <stop offset="100%" stopColor="#4f7fe0" />
        </linearGradient>
      </defs>
      <line className="chart-base" x1="0" y1={h - pad} x2={w} y2={h - pad} />
      {points.map((p, i) => {
        const bh = Math.max(2, (p.cost_cents / max) * (h - pad * 2));
        const x = i * (barW + gap);
        const y = h - pad - bh;
        const hour = p.bucket.slice(11, 13);
        return (
          <g key={p.bucket}>
            <rect className="bar" x={x} y={y} width={barW} height={bh} rx={3} fill="url(#barFill)">
              <title>{`${hour}:00 — ${usd(p.cost_cents)}`}</title>
            </rect>
            {i % 4 === 0 && (
              <text className="chart-axis" x={x + barW / 2} y={h - 4} textAnchor="middle">
                {hour}
              </text>
            )}
          </g>
        );
      })}
    </svg>
  );
}

function Breakdown({
  label,
  kind,
  rows,
}: {
  label: string;
  kind: "agent" | "app";
  rows: { name: string; cost_cents: number }[];
}) {
  const total = rows.reduce((s, r) => s + r.cost_cents, 0) || 1;
  return (
    <div className="card flush">
      <div className="card-h">
        <h2>{label}</h2>
        <span className="meta">last 60 min</span>
      </div>
      {rows.length === 0 ? (
        <p className="empty">No spend yet.</p>
      ) : (
        <table className="table">
          <tbody>
            {rows.map((r) => (
              <tr
                key={r.name}
                style={{ cursor: "pointer" }}
                title={`Drill into ${kind} ${r.name}`}
                onClick={() =>
                  window.dispatchEvent(new CustomEvent("usage:filter", { detail: { [kind]: r.name } }))
                }
              >
                <td>{r.name}</td>
                <td className="muted num" style={{ width: 64 }}>
                  {Math.round((r.cost_cents / total) * 100)}%
                </td>
                <td className="num" style={{ width: 88 }}>
                  {usd(r.cost_cents)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

/** A read-only spend breakdown table (no usage drill-down). Used for the
 *  model / provider / key slices, which have no Usage filter to dispatch to.
 *  Mirrors `Breakdown`'s look (percent + usd columns) without the click row. */
function StaticBreakdown({ label, rows }: { label: string; rows: { name: string; cost_cents: number }[] }) {
  const total = rows.reduce((s, r) => s + r.cost_cents, 0) || 1;
  return (
    <div className="card flush">
      <div className="card-h">
        <h2>{label}</h2>
        <span className="meta">last 60 min</span>
      </div>
      {rows.length === 0 ? (
        <p className="empty">No spend yet.</p>
      ) : (
        <table className="table">
          <tbody>
            {rows.map((r) => (
              <tr key={r.name}>
                <td>{r.name}</td>
                <td className="muted num" style={{ width: 64 }}>
                  {Math.round((r.cost_cents / total) * 100)}%
                </td>
                <td className="num" style={{ width: 88 }}>
                  {usd(r.cost_cents)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

/** Success/error-rate analytics: error rate %, blocked count, top failure
 *  reasons. Content-free (counts only). */
function ErrorRate({ stats }: { stats: OutcomeStats }) {
  const errors = stats.total - stats.success;
  const errorPct = stats.total === 0 ? 0 : Math.round((errors / stats.total) * 100);
  return (
    <div className="card flush">
      <div className="card-h">
        <h2>Error rate</h2>
        <span className="meta">last 60 min</span>
      </div>
      {stats.total === 0 ? (
        <p className="empty">No requests yet.</p>
      ) : (
        <>
          <div className="grid-2" style={{ marginBottom: 8 }}>
            <div className="kpi">
              <div className="kpi-label">Errors · {stats.total} reqs</div>
              <div className={"kpi-value" + (errorPct > 0 ? " warn" : "")}>{errorPct}%</div>
              <div className="kpi-sub">
                {errors} of {stats.total} failed
              </div>
            </div>
            <div className="kpi">
              <div className="kpi-label">Blocked</div>
              <div className={"kpi-value" + (stats.blocked > 0 ? " bad" : "")}>{stats.blocked}</div>
              <div className="kpi-sub">stopped by a cap</div>
            </div>
          </div>
          {stats.failures.length > 0 && (
            <table className="table">
              <tbody>
                {stats.failures.map((f) => (
                  <tr key={f.outcome}>
                    <td>{f.outcome}</td>
                    <td className="num" style={{ width: 64 }}>
                      {f.count}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}
    </div>
  );
}

/** Latency percentiles: total request latency + time-to-first-token (TTFT),
 *  p50/p90/p99. Content-free (millisecond numbers only). TTFT is populated only
 *  by streamed requests; the row shows "—" with an "n=0" hint when no streaming
 *  traffic fell in the window. */
function Latency({ stats }: { stats: LatencyPercentiles }) {
  const ms = (v: number | null): string => (v == null ? "—" : `${v} ms`);
  return (
    <div className="card flush">
      <div className="card-h">
        <h2>Latency</h2>
        <span className="meta">last 60 min</span>
      </div>
      {stats.total_count === 0 ? (
        <p className="empty">No requests yet.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th></th>
              <th className="num">p50</th>
              <th className="num">p90</th>
              <th className="num">p99</th>
            </tr>
          </thead>
          <tbody>
            <tr title={`Total request latency · n=${stats.total_count}`}>
              <td>Total</td>
              <td className="num">{ms(stats.total_p50_ms)}</td>
              <td className="num">{ms(stats.total_p90_ms)}</td>
              <td className="num">{ms(stats.total_p99_ms)}</td>
            </tr>
            <tr title={`Time to first token (streaming only) · n=${stats.ttft_count}`}>
              <td>
                TTFT
                {stats.ttft_count === 0 && <span className="muted"> · n=0</span>}
              </td>
              <td className="num">{ms(stats.ttft_p50_ms)}</td>
              <td className="num">{ms(stats.ttft_p90_ms)}</td>
              <td className="num">{ms(stats.ttft_p99_ms)}</td>
            </tr>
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
  const [models, setModels] = useState<PerModelRow[]>([]);
  const [providers, setProviders] = useState<PerProviderRow[]>([]);
  const [keys, setKeys] = useState<PerKeyRow[]>([]);
  const [outcomes, setOutcomes] = useState<OutcomeStats>({
    total: 0,
    success: 0,
    blocked: 0,
    failures: [],
  });
  const [latency, setLatency] = useState<LatencyPercentiles>({
    total_count: 0,
    total_p50_ms: null,
    total_p90_ms: null,
    total_p99_ms: null,
    ttft_count: 0,
    ttft_p50_ms: null,
    ttft_p90_ms: null,
    ttft_p99_ms: null,
  });
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const refresh = () => {
    fetchSeries(1440).then(setSeries);
    fetchPerAgent(60).then(setAgents);
    fetchPerApp(60).then(setApps);
    fetchPerModel(60).then(setModels);
    fetchPerProvider(60).then(setProviders);
    fetchPerKey(60).then(setKeys);
    fetchOutcomes(60).then(setOutcomes);
    fetchLatency(60).then(setLatency);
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
    <>
      <div className="card">
        <div className="card-h">
          <h2>Spend over time</h2>
          <span className="meta">
            hourly · last 24h
            <a
              href={exportCsvUrl(1440)}
              download
              className="meta"
              style={{ marginLeft: 12 }}
              title="Download the last 24h of events as CSV"
            >
              Download CSV
            </a>
          </span>
        </div>
        <SpendChart points={series} />
      </div>
      <div className="grid-2">
        <Breakdown
          label="By agent"
          kind="agent"
          rows={agents.map((a) => ({ name: a.agent_id, cost_cents: a.cost_cents }))}
        />
        <Breakdown
          label="By app"
          kind="app"
          rows={apps.map((a) => ({ name: a.app, cost_cents: a.cost_cents }))}
        />
      </div>
      <div className="grid-2">
        <StaticBreakdown
          label="By model"
          rows={models.map((m) => ({ name: m.model, cost_cents: m.cost_cents }))}
        />
        <StaticBreakdown
          label="By provider"
          rows={providers.map((p) => ({ name: p.provider, cost_cents: p.cost_cents }))}
        />
      </div>
      <div className="grid-2">
        <StaticBreakdown
          label="By key"
          rows={keys.map((k) => ({ name: k.key_id, cost_cents: k.cost_cents }))}
        />
        <ErrorRate stats={outcomes} />
      </div>
      <div className="grid-2">
        <Latency stats={latency} />
      </div>
    </>
  );
}
