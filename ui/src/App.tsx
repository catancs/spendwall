import { useEffect, useState } from "react";
import { fetchAuthCheck, fetchPeriodTotal } from "./api";
import { Spend } from "./Spend";
import { Approvals } from "./Approvals";
import { Activity } from "./Activity";
import { Anomalies } from "./Anomalies";

export function App() {
  const [mode, setMode] = useState<string>("loading");
  const [total, setTotal] = useState<number>(0);

  useEffect(() => {
    fetchAuthCheck().then(({ mode }) => setMode(mode));
    fetchPeriodTotal(60).then(setTotal);
  }, []);

  if (mode === "loading") return <div>Loading…</div>;

  return (
    <div style={{ fontFamily: "system-ui", padding: 24 }}>
      <h1>Spendwall</h1>
      <p>
        Auth mode: <strong>{mode}</strong>
      </p>
      <p>
        Last 60 minutes: <strong>${(total / 100).toFixed(2)}</strong>
      </p>
      <Spend />
      <Approvals />
      <Activity />
      <Anomalies />
    </div>
  );
}
