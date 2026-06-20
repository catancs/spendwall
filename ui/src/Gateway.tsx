import { useEffect, useState } from "react";
import {
  fetchGateway,
  saveGateway,
  type GatewayConfig,
  type GatewayView,
  type Match,
  type MemberStatus,
  type Pool,
  type PoolStatus,
} from "./api";

/** Map a member's live circuit-breaker state to a health badge. Green when the
 *  breaker is closed (healthy), amber on half-open (probing back), red on open
 *  (taken out of rotation). An unknown/absent status reads as a neutral "?". */
function HealthBadge({ status }: { status: MemberStatus | undefined }) {
  if (!status) return <span className="badge badge-neutral">unknown</span>;
  if (status.state === "open") return <span className="badge badge-bad">down</span>;
  if (status.state === "half_open") return <span className="badge badge-warn">recovering</span>;
  return <span className="badge badge-good">healthy</span>;
}

/** One-line summary of a routing match predicate. An empty match (no fields)
 *  is the catch-all and reads as "any request". */
function matchSummary(m: Match): string {
  const parts: string[] = [];
  if (m.model) parts.push(`model=${m.model}`);
  if (m.agent) parts.push(`agent=${m.agent}`);
  if (m.tag) {
    for (const [k, v] of Object.entries(m.tag)) parts.push(`tag:${k}=${v}`);
  }
  return parts.length ? parts.join(" · ") : "any request";
}

/** Render a pool's members, matching live `pools_status` members to config
 *  members by `base_url` so each row gets its own health badge. */
function PoolItem({ pool, status }: { pool: Pool; status: PoolStatus | undefined }) {
  const byUrl = new Map((status?.members ?? []).map((m) => [m.base_url, m]));
  return (
    <div className="item">
      <div className="item-top">
        <span className="item-agent">{pool.name}</span>
        <span className="badge badge-neutral">{pool.wire}</span>
        {pool.cache && <span className="badge badge-info">cache on</span>}
      </div>
      {pool.member.length === 0 ? (
        <div className="item-note">No members in this pool.</div>
      ) : (
        <div className="chips" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}>
          {pool.member.map((mem) => (
            <div
              key={mem.base_url}
              style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}
            >
              <HealthBadge status={byUrl.get(mem.base_url)} />
              <span className="chip" style={{ wordBreak: "break-all" }}>
                {mem.base_url}
              </span>
              <span className="chip">
                weight <b>{mem.weight}</b>
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function Gateway() {
  const [view, setView] = useState<GatewayView | null>(null);
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const refresh = () => {
    fetchGateway()
      .then(setView)
      .catch(() => setView(null));
  };
  useEffect(() => {
    refresh();
  }, []);

  // Seed the editor with the current config (pretty-printed) when opened.
  const toggleEdit = () => {
    setError(null);
    setSaved(false);
    if (!open && view) setDraft(JSON.stringify(view.config, null, 2));
    setOpen((o) => !o);
  };

  const submit = async () => {
    setError(null);
    setSaved(false);
    let config: GatewayConfig;
    try {
      config = JSON.parse(draft) as GatewayConfig;
    } catch (e) {
      setError(`Invalid JSON: ${e instanceof Error ? e.message : String(e)}`);
      return;
    }
    try {
      await saveGateway(config);
      setSaved(true);
      setOpen(false);
      refresh();
    } catch (e) {
      // Surface backend validation messages (400 { error }).
      setError(String(e instanceof Error ? e.message : e));
    }
  };

  const config = view?.config;
  const pools = config?.pool ?? [];
  const rules = config?.rule ?? [];
  const statusByName = new Map((view?.pools_status ?? []).map((s) => [s.name, s]));
  const cacheStats = view?.cache_stats ?? null;
  const inert = pools.length === 0 && rules.length === 0;

  return (
    <div className="card flush">
      <div className="card-h">
        <h2>
          Gateway
          {pools.length > 0 && <span className="count">{pools.length}</span>}
        </h2>
        <button className="btn" onClick={toggleEdit}>
          {open ? "Cancel" : "Edit config"}
        </button>
      </div>

      {open && (
        <div className="item">
          <p className="empty" style={{ padding: "0 0 10px" }}>
            Edit the full gateway config as JSON (pools, rules, cache). Saving replaces the entire
            config.
          </p>
          <textarea
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            spellCheck={false}
            rows={18}
            style={{
              width: "100%",
              boxSizing: "border-box",
              fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
              fontSize: 12,
              lineHeight: 1.5,
              color: "var(--text)",
              background: "rgba(255, 255, 255, 0.04)",
              border: "1px solid var(--line)",
              borderRadius: 8,
              padding: 10,
              resize: "vertical",
            }}
          />
          <div className="item-actions">
            <button className="btn btn-primary" onClick={submit}>
              Save config
            </button>
          </div>
          {error && (
            <div className="item-note" style={{ color: "var(--bad)" }}>
              {error}
            </div>
          )}
        </div>
      )}

      {saved && !open && (
        <div className="item-note" style={{ color: "var(--good)" }}>
          Gateway config saved.
        </div>
      )}

      {inert ? (
        <p className="empty">No gateway pools configured. The gateway is inert until you add a pool.</p>
      ) : (
        <>
          <h3 className="section-title">Pools</h3>
          {pools.length === 0 ? (
            <p className="empty">No pools configured.</p>
          ) : (
            pools.map((p) => <PoolItem key={p.name} pool={p} status={statusByName.get(p.name)} />)
          )}

          <h3 className="section-title" style={{ marginTop: 20 }}>
            Rules
          </h3>
          {rules.length === 0 ? (
            <p className="empty">No routing rules. Requests fall through to the default pool.</p>
          ) : (
            <table className="table">
              <thead>
                <tr>
                  <th className="num">#</th>
                  <th>Match</th>
                  <th>Pool</th>
                </tr>
              </thead>
              <tbody>
                {rules.map((r, i) => (
                  <tr key={i}>
                    <td className="num muted">{i + 1}</td>
                    <td className="muted">{matchSummary(r.match)}</td>
                    <td>
                      <span className="badge badge-neutral">{r.pool}</span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          <h3 className="section-title" style={{ marginTop: 20 }}>
            Cache
          </h3>
          {cacheStats == null ? (
            <p className="empty">Caching disabled / no stats.</p>
          ) : (
            <div className="chips" style={{ alignItems: "center" }}>
              <span className="chip">
                entries <b>{cacheStats.entries}</b>
              </span>
              <span className="chip">
                hit rate <b>{(cacheStats.hit_rate * 100).toFixed(1)}%</b>
              </span>
              <span className="chip">
                hits <b>{cacheStats.hits}</b>
              </span>
              <span className="chip">
                misses <b>{cacheStats.misses}</b>
              </span>
            </div>
          )}
        </>
      )}
    </div>
  );
}
