import { useEffect, useState } from "react";
import { fetchCaps, saveCap, deleteCap, type CapRow, type ScopePredicate } from "./api";

const PERIODS = ["1h", "1d", "7d", "30d"] as const;
const ACTIONS = ["block", "require_approval", "alert"] as const;

const ACTION_CLASS: Record<CapRow["action"], string> = {
  block: "badge badge-bad",
  require_approval: "badge badge-warn",
  alert: "badge badge-info",
};

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

function scopeSummary(s: ScopePredicate): string {
  const parts: string[] = [];
  if (s.provider) parts.push(`provider=${s.provider}`);
  if (s.agent_id) parts.push(`agent=${s.agent_id}`);
  if (s.model_glob) parts.push(`model=${s.model_glob}`);
  if (s.app) parts.push(`app=${s.app}`);
  return parts.length ? parts.join(" · ") : "all spend";
}

const BLANK = {
  id: "",
  period: "1d" as (typeof PERIODS)[number],
  dollars: "",
  action: "block" as CapRow["action"],
  provider: "",
  agent: "",
};

export function Caps() {
  const [rows, setRows] = useState<CapRow[]>([]);
  const [form, setForm] = useState({ ...BLANK });
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);

  const refresh = () => fetchCaps().then(setRows);
  useEffect(() => {
    refresh();
  }, []);

  const submit = async () => {
    setError(null);
    const cents = Math.round(parseFloat(form.dollars) * 100);
    if (!form.id.trim() || Number.isNaN(cents)) {
      setError("id and a numeric limit are required");
      return;
    }
    const scope: ScopePredicate = {};
    if (form.provider.trim()) scope.provider = form.provider.trim();
    if (form.agent.trim()) scope.agent_id = form.agent.trim();
    try {
      await saveCap({ id: form.id.trim(), period: form.period, limit_cents: cents, action: form.action, scope });
      setForm({ ...BLANK });
      setOpen(false);
      refresh();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
    }
  };

  const remove = async (id: string) => {
    if (!confirm(`Delete cap "${id}"?`)) return;
    await deleteCap(id);
    refresh();
  };

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Caps
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
        <button className="btn" onClick={() => setOpen((o) => !o)}>
          {open ? "Cancel" : "Add cap"}
        </button>
      </div>

      {open && (
        <div className="item">
          <div className="chips" style={{ alignItems: "center" }}>
            <input
              className="chip"
              placeholder="id"
              value={form.id}
              onChange={(e) => setForm({ ...form, id: e.target.value })}
            />
            <input
              className="chip"
              style={{ width: 90 }}
              placeholder="limit $"
              value={form.dollars}
              onChange={(e) => setForm({ ...form, dollars: e.target.value })}
            />
            <select
              className="chip"
              value={form.period}
              onChange={(e) => setForm({ ...form, period: e.target.value as (typeof PERIODS)[number] })}
            >
              {PERIODS.map((p) => (
                <option key={p} value={p}>
                  per {p}
                </option>
              ))}
            </select>
            <select
              className="chip"
              value={form.action}
              onChange={(e) => setForm({ ...form, action: e.target.value as CapRow["action"] })}
            >
              {ACTIONS.map((a) => (
                <option key={a} value={a}>
                  {a.replace("_", " ")}
                </option>
              ))}
            </select>
            <input
              className="chip"
              placeholder="provider (opt)"
              value={form.provider}
              onChange={(e) => setForm({ ...form, provider: e.target.value })}
            />
            <input
              className="chip"
              placeholder="agent (opt)"
              value={form.agent}
              onChange={(e) => setForm({ ...form, agent: e.target.value })}
            />
            <button className="btn btn-primary" onClick={submit}>
              Save
            </button>
          </div>
          {error && <div className="item-note" style={{ color: "var(--bad)" }}>{error}</div>}
        </div>
      )}

      {rows.length === 0 ? (
        <p className="empty">No caps configured. Add one to start enforcing limits.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>ID</th>
              <th>Scope</th>
              <th className="num">Limit</th>
              <th>Period</th>
              <th>Action</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {rows.map((c) => (
              <tr key={c.id}>
                <td>{c.id}</td>
                <td className="muted">{scopeSummary(c.scope)}</td>
                <td className="num">{usd(c.limit_cents)}</td>
                <td className="muted">{c.period}</td>
                <td>
                  <span className={ACTION_CLASS[c.action]}>{c.action.replace("_", " ")}</span>
                </td>
                <td className="num">
                  <button className="btn btn-danger" onClick={() => remove(c.id)}>
                    Delete
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
