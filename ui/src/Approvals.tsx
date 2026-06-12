import { useEffect, useState } from "react";
import { fetchApprovals, resolveApproval, type Approval } from "./api";
import { connectEvents } from "./ws";

export function Approvals() {
  const [rows, setRows] = useState<Approval[]>([]);

  const refresh = () => {
    fetchApprovals().then(setRows);
  };

  useEffect(() => {
    refresh();
    // Live-update on create/resolve events from the panel WS.
    const disconnect = connectEvents((ev) => {
      if (ev.kind === "approval_created" || ev.kind === "approval_resolved") {
        refresh();
      }
    });
    return disconnect;
  }, []);

  const act = async (id: string, action: "granted" | "denied") => {
    setRows((rs) => rs.filter((r) => r.id !== id)); // optimistic remove
    try {
      await resolveApproval(id, action);
    } catch {
      // Resolve failed — re-fetch to restore the row we optimistically removed.
      refresh();
      return;
    }
    refresh();
  };

  if (rows.length === 0) {
    return (
      <section style={{ marginTop: 24 }}>
        <h2>Pending approvals</h2>
        <p style={{ color: "#666" }}>No pending approvals.</p>
      </section>
    );
  }

  return (
    <section style={{ marginTop: 24 }}>
      <h2>Pending approvals ({rows.length})</h2>
      <ul style={{ listStyle: "none", padding: 0 }}>
        {rows.map((r) => (
          <li
            key={r.id}
            style={{ border: "1px solid #ddd", borderRadius: 8, padding: 12, marginBottom: 8 }}
          >
            <div>
              <strong>{r.agent_id}</strong> — {r.requested_action}
            </div>
            <div>
              Estimated: <strong>${(r.estimated_cost_cents / 100).toFixed(2)}</strong>
            </div>
            {r.justification && <div style={{ color: "#444" }}>{r.justification}</div>}
            <div style={{ marginTop: 8, display: "flex", gap: 8 }}>
              <button onClick={() => act(r.id, "granted")}>Approve</button>
              <button onClick={() => act(r.id, "denied")}>Deny</button>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
