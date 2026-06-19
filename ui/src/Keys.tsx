import { useEffect, useState } from "react";
import { fetchKeys, createKey, revokeKey, type KeyRow, type ScopePredicate } from "./api";

const PERIODS = ["1h", "1d", "7d", "30d"] as const;
const ACTIONS = ["block", "require_approval", "alert"] as const;

const STATUS_CLASS: Record<KeyRow["status"], string> = {
  active: "badge badge-good",
  revoked: "badge badge-neutral",
  expired: "badge badge-warn",
};

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

/** Compact one-line scope description (local copy of Caps' helper). */
function scopeSummary(s: ScopePredicate): string {
  const parts: string[] = [];
  if (s.provider) parts.push(`provider=${s.provider}`);
  if (s.agent_id) parts.push(`agent=${s.agent_id}`);
  if (s.model_glob) parts.push(`model=${s.model_glob}`);
  if (s.app) parts.push(`app=${s.app}`);
  return parts.length ? parts.join(" · ") : "all spend";
}

/** Human budget string, e.g. "$5.00 / 30d block", or "—" when unbudgeted. */
function budgetSummary(b: KeyRow["budget"]): string {
  if (!b) return "—";
  return `${usd(b.limit_cents)} / ${b.period} ${b.action.replace("_", " ")}`;
}

const BLANK = {
  id: "",
  provider: "",
  agent: "",
  model: "",
  dollars: "",
  period: "30d" as (typeof PERIODS)[number],
  action: "block" as (typeof ACTIONS)[number],
  expires: "",
};

export function Keys() {
  const [rows, setRows] = useState<KeyRow[]>([]);
  const [form, setForm] = useState({ ...BLANK });
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  // The one-time secret token, shown after a successful create. Cleared on
  // the next create / cancel; never re-fetchable.
  const [newToken, setNewToken] = useState<{ id: string; token: string } | null>(null);

  const refresh = () => {
    fetchKeys().then(setRows);
  };
  useEffect(() => {
    refresh();
  }, []);

  const submit = async () => {
    setError(null);
    if (!form.id.trim()) {
      setError("id is required");
      return;
    }
    const scope: ScopePredicate = {};
    if (form.provider.trim()) scope.provider = form.provider.trim();
    if (form.agent.trim()) scope.agent_id = form.agent.trim();
    if (form.model.trim()) scope.model_glob = form.model.trim();

    const body: Parameters<typeof createKey>[0] = { id: form.id.trim() };
    if (Object.keys(scope).length) body.scope = scope;
    if (form.dollars.trim()) {
      const cents = Math.round(parseFloat(form.dollars) * 100);
      if (Number.isNaN(cents)) {
        setError("budget limit must be numeric");
        return;
      }
      body.budget = { period: form.period, limit_cents: cents, action: form.action };
    }
    if (form.expires.trim()) body.expires_at = form.expires.trim();

    try {
      const created = await createKey(body);
      setForm({ ...BLANK });
      setOpen(false);
      setNewToken(created);
      refresh();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
    }
  };

  const revoke = async (id: string) => {
    if (!confirm(`Revoke key "${id}"? Requests using it will be rejected.`)) return;
    await revokeKey(id);
    refresh();
  };

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Keys
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
        <button
          className="btn"
          onClick={() => {
            setNewToken(null);
            setOpen((o) => !o);
          }}
        >
          {open ? "Cancel" : "Add key"}
        </button>
      </div>

      {newToken && (
        <div className="item">
          <div>
            New key <b>{newToken.id}</b>:{" "}
            <code style={{ userSelect: "all", wordBreak: "break-all" }}>{newToken.token}</code>
          </div>
          <div className="item-note" style={{ color: "var(--warn)" }}>
            Copy this now — it will not be shown again.
          </div>
        </div>
      )}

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
            <input
              className="chip"
              placeholder="model glob (opt)"
              value={form.model}
              onChange={(e) => setForm({ ...form, model: e.target.value })}
            />
            <input
              className="chip"
              style={{ width: 110 }}
              placeholder="budget $ (opt)"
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
              onChange={(e) => setForm({ ...form, action: e.target.value as (typeof ACTIONS)[number] })}
            >
              {ACTIONS.map((a) => (
                <option key={a} value={a}>
                  {a.replace("_", " ")}
                </option>
              ))}
            </select>
            <input
              className="chip"
              type="date"
              title="expires (opt)"
              value={form.expires}
              onChange={(e) => setForm({ ...form, expires: e.target.value })}
            />
            <button className="btn btn-primary" onClick={submit}>
              Create
            </button>
          </div>
          {error && (
            <div className="item-note" style={{ color: "var(--bad)" }}>
              {error}
            </div>
          )}
        </div>
      )}

      {rows.length === 0 ? (
        <p className="empty">No keys issued. Add one to mint a scoped virtual key.</p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>ID</th>
              <th>Scope</th>
              <th>Budget</th>
              <th>Status</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {rows.map((k) => (
              <tr key={k.id}>
                <td>{k.id}</td>
                <td className="muted">{scopeSummary(k.scope)}</td>
                <td className="muted">{budgetSummary(k.budget)}</td>
                <td>
                  <span className={STATUS_CLASS[k.status]}>{k.status}</span>
                </td>
                <td className="num">
                  {k.status === "active" && (
                    <button className="btn btn-danger" onClick={() => revoke(k.id)}>
                      Revoke
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
