import { useEffect, useState } from "react";
import {
  fetchAuthCheck,
  fetchPeriodTotal,
  fetchRecent,
  fetchAnomalies,
  fetchApprovals,
} from "./api";
import { connectEvents } from "./ws";
import { Controls } from "./Controls";
import { Caps } from "./Caps";
import { RateLimits } from "./RateLimits";
import { Keys } from "./Keys";
import { Gateway } from "./Gateway";
import { Spend } from "./Spend";
import { Usage } from "./Usage";
import { Approvals } from "./Approvals";
import { Activity } from "./Activity";
import { Anomalies } from "./Anomalies";
import { Teams } from "./Teams";
import { Users } from "./Users";
import { Settings } from "./Settings";

function usd(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

interface Kpis {
  total24h: number;
  pending: number;
  blocked24h: number;
  anomalies: number;
}

export function App() {
  const [mode, setMode] = useState<string>("loading");
  // Current session role (Tier 2). null = Open mode / not logged in → treated as
  // full admin to preserve the pre-RBAC single-user experience.
  const [role, setRole] = useState<string | null>(null);
  // Whether OIDC SSO is configured (Tier 2 §7). Surfaces the "Sign in with SSO"
  // button on the login screen.
  const [ssoEnabled, setSsoEnabled] = useState<boolean>(false);
  const [k, setK] = useState<Kpis>({ total24h: 0, pending: 0, blocked24h: 0, anomalies: 0 });

  const refresh = () => {
    fetchPeriodTotal(1440).then((total24h) => setK((p) => ({ ...p, total24h })));
    fetchApprovals().then(({ rows }) => setK((p) => ({ ...p, pending: rows.length })));
    fetchRecent(1440).then((rows) =>
      setK((p) => ({ ...p, blocked24h: rows.filter((r) => r.decision === "blocked").length })),
    );
    fetchAnomalies().then((rows) => setK((p) => ({ ...p, anomalies: rows.length })));
  };

  useEffect(() => {
    fetchAuthCheck().then(({ mode, role, sso_enabled }) => {
      setMode(mode);
      setRole(role);
      setSsoEnabled(Boolean(sso_enabled));
    });
    refresh();
    const disconnect = connectEvents(() => refresh());
    return disconnect;
  }, []);

  if (mode === "loading") return <div className="app">Loading…</div>;

  // Login mode + no session yet (role === null) + SSO configured → offer the
  // "Sign in with SSO" button. A plain anchor to the login route: the server
  // 302s to the IdP and the callback mints the cookie session. Defense-in-depth
  // only — the OIDC routes refuse to start a flow when SSO is disabled.
  if (mode === "login" && role === null && ssoEnabled) {
    return (
      <div className="app">
        <header className="topbar">
          <div className="brand">
            <div className="brand-mark" />
            <h1>Spendwall</h1>
          </div>
        </header>
        <section className="kpis">
          <div className="kpi">
            <div className="kpi-label">Sign in</div>
            <a className="btn" href="/api/auth/oidc/login">
              Sign in with SSO
            </a>
            <div className="kpi-sub">or sign in with your username and password</div>
          </div>
        </section>
      </div>
    );
  }

  // Defense-in-depth gating (server is the real gate, see authz.rs):
  //   canManage — member or admin (or Open mode): caps, keys, labels, approvals.
  //   canAdmin  — admin only (or Open mode): kill-switch, alerts/settings.
  // A `viewer` (and only a viewer) sees a read-only dashboard.
  const canManage = role === null || role === "admin" || role === "member";
  const canAdmin = role === null || role === "admin";

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <div className="brand-mark" />
          <h1>Spendwall</h1>
        </div>
        <span className="status-pill">
          <span className="status-dot" />
          live · {mode} mode
        </span>
      </header>

      <section className="kpis">
        <div className="kpi">
          <div className="kpi-label">Spend · 24h</div>
          <div className="kpi-value">{usd(k.total24h)}</div>
          <div className="kpi-sub">across all agents</div>
        </div>
        <div className="kpi">
          <div className="kpi-label">Pending approvals</div>
          <div className={"kpi-value" + (k.pending > 0 ? " accent" : "")}>{k.pending}</div>
          <div className="kpi-sub">awaiting a decision</div>
        </div>
        <div className="kpi">
          <div className="kpi-label">Blocked · 24h</div>
          <div className={"kpi-value" + (k.blocked24h > 0 ? " warn" : "")}>{k.blocked24h}</div>
          <div className="kpi-sub">spends stopped by a cap</div>
        </div>
        <div className="kpi">
          <div className="kpi-label">Anomalies</div>
          <div className={"kpi-value" + (k.anomalies > 0 ? " bad" : "")}>{k.anomalies}</div>
          <div className="kpi-sub">detected spend spikes</div>
        </div>
      </section>

      {canAdmin && <Controls />}
      {canManage && <Caps />}
      {canManage && <RateLimits />}
      {canManage && <Keys />}
      {canManage && <Gateway />}
      <Spend />
      <Usage />
      {canManage && <Approvals />}
      <Activity />
      <Anomalies />
      {canAdmin && <Teams />}
      {canAdmin && <Users />}
      {canAdmin && <Settings />}
    </div>
  );
}
