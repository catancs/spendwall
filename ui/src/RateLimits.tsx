import { useEffect, useState } from "react";
import { fetchRateLimits, type RateLimitRow, type ScopePredicate } from "./api";

/** Compact d/h/m/s string from a seconds count, e.g. "1d" / "5h" / "60s". */
function compactWindow(secs: number): string {
  if (secs >= 86400 && secs % 86400 === 0) return `${secs / 86400}d`;
  if (secs >= 3600 && secs % 3600 === 0) return `${secs / 3600}h`;
  if (secs >= 60 && secs % 60 === 0) return `${secs / 60}m`;
  return `${secs}s`;
}

/** Scope summary mirroring Caps; rate limits commonly scope on key_id. */
function scopeSummary(s: ScopePredicate): string {
  const parts: string[] = [];
  if (s.provider) parts.push(`provider=${s.provider}`);
  if (s.agent_id) parts.push(`agent=${s.agent_id}`);
  if (s.model_glob) parts.push(`model=${s.model_glob}`);
  if (s.app) parts.push(`app=${s.app}`);
  if (s.key_id) parts.push(`key=${s.key_id}`);
  return parts.length ? parts.join(" · ") : "all requests";
}

/** Read-only listing of configured request/token rate-limit rules. Rules are
 *  edited on disk (ratelimits.toml) and hot-reloaded by the daemon, so this
 *  card has no add/edit/delete affordances — it mirrors what is enforced. */
export function RateLimits() {
  const [rows, setRows] = useState<RateLimitRow[]>([]);

  useEffect(() => {
    fetchRateLimits()
      .then(setRows)
      .catch(() => setRows([]));
  }, []);

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Rate limits
          {rows.length > 0 && <span className="count">{rows.length}</span>}
        </h2>
      </div>

      {rows.length === 0 ? (
        <p className="empty">
          No rate limits configured. Add <code>[[ratelimit]]</code> entries to <code>ratelimits.toml</code> to
          enforce RPM/TPM.
        </p>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>ID</th>
              <th>Scope</th>
              <th>Window</th>
              <th className="num">Max requests</th>
              <th className="num">Max tokens</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id}>
                <td>{r.id}</td>
                <td className="muted">{scopeSummary(r.scope)}</td>
                <td className="muted">{compactWindow(r.window_secs)}</td>
                <td className="num">{r.max_requests != null ? r.max_requests.toLocaleString() : "—"}</td>
                <td className="num">{r.max_tokens != null ? r.max_tokens.toLocaleString() : "—"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
