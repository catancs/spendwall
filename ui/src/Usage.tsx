import { useEffect, useRef, useState } from "react";
import { fetchEvents, type SpendEventRow } from "./api";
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
    decision === "blocked"
      ? "badge badge-bad"
      : decision === "require_approval"
        ? "badge badge-warn"
        : "badge badge-neutral";
  return <span className={cls}>{decision.replace("_", " ")}</span>;
}

const WINDOWS: { label: string; minutes: number }[] = [
  { label: "1h", minutes: 60 },
  { label: "24h", minutes: 1440 },
  { label: "7d", minutes: 10080 },
  { label: "30d", minutes: 43200 },
];

/** Detail of the `usage:filter` window event a breakdown row dispatches to
 *  pre-fill this card. Set the axis you want; the rest clear. */
export interface UsageFilterDetail {
  agent?: string;
  app?: string;
}

export function Usage() {
  const [agent, setAgent] = useState("");
  const [app, setApp] = useState("");
  const [tagKey, setTagKey] = useState("");
  const [tagValue, setTagValue] = useState("");
  const [minutes, setMinutes] = useState(1440);
  const [rows, setRows] = useState<SpendEventRow[]>([]);
  const [tick, setTick] = useState(0);
  const root = useRef<HTMLDivElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Debounced refetch on any filter change (or a `tick` bump from new spend).
  useEffect(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      fetchEvents({ agent, app, tagKey, tagValue, sinceMinutes: minutes }).then(setRows);
    }, 300);
    return () => {
      if (timer.current) clearTimeout(timer.current);
    };
  }, [agent, app, tagKey, tagValue, minutes, tick]);

  // One WS subscription for the card's lifetime; new spend bumps the tick.
  useEffect(() => {
    const disconnect = connectEvents((ev) => {
      if (ev.kind === "spend_observed") setTick((t) => t + 1);
    });
    return disconnect;
  }, []);

  // Pre-fill from a breakdown-row click, then scroll the card into view.
  useEffect(() => {
    const onFilter = (e: Event) => {
      const d = (e as CustomEvent<UsageFilterDetail>).detail;
      setAgent(d.agent ?? "");
      setApp(d.app ?? "");
      setTagKey("");
      setTagValue("");
      root.current?.scrollIntoView({ behavior: "smooth", block: "start" });
    };
    window.addEventListener("usage:filter", onFilter as EventListener);
    return () => window.removeEventListener("usage:filter", onFilter as EventListener);
  }, []);

  return (
    <div className="card flush" ref={root}>
      <div className="card-h">
        <h2>
          Usage
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
        <span className="meta">per-request drill-down</span>
      </div>
      <div className="item">
        <div className="chips" style={{ alignItems: "center" }}>
          <input className="chip" placeholder="agent" value={agent} onChange={(e) => setAgent(e.target.value)} />
          <input className="chip" placeholder="app" value={app} onChange={(e) => setApp(e.target.value)} />
          <input
            className="chip"
            placeholder="tag key"
            value={tagKey}
            onChange={(e) => setTagKey(e.target.value)}
          />
          <input
            className="chip"
            placeholder="tag value"
            value={tagValue}
            onChange={(e) => setTagValue(e.target.value)}
          />
          <select className="chip" value={minutes} onChange={(e) => setMinutes(Number(e.target.value))}>
            {WINDOWS.map((w) => (
              <option key={w.minutes} value={w.minutes}>
                {w.label}
              </option>
            ))}
          </select>
        </div>
      </div>
      {rows.length === 0 ? (
        <p className="empty">No matching events.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>Time</th>
              <th>Agent</th>
              <th>Provider</th>
              <th>Decision</th>
              <th className="num">Est.</th>
              <th className="num">Actual</th>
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
                <td className="num">{usd(r.actual_cost_cents)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
