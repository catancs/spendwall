// Typed mirror of crates/panel/src/ws.rs PanelEvent (internally tagged "kind").
export type PanelEvent =
  | { kind: "heartbeat" }
  | { kind: "spend_observed"; agent_id: string; cost_cents: number }
  | { kind: "kill_switch_changed"; on: boolean; reason: string }
  | { kind: "approval_created"; approval_id: string }
  | { kind: "approval_resolved"; approval_id: string; decision: string }
  | { kind: "approval_consumed"; approval_id: string; remaining_cents: number }
  // NOTE: the detector kind is on the wire as `anomaly_kind`, NOT `kind`.
  // `kind` is the event-type discriminator ("anomaly_detected"); the Rust
  // field `kind` serializes as `anomaly_kind` to avoid colliding with it.
  | {
      kind: "anomaly_detected";
      agent_id: string;
      anomaly_kind: "event_cost" | "daily_spend";
      severity: "info" | "warning" | "critical";
    };

/// Connect to the panel event stream (/api/events). Reconnects with backoff.
/// Returns a disconnect function.
export function connectEvents(onEvent: (ev: PanelEvent) => void): () => void {
  let closed = false;
  let sock: WebSocket | null = null;
  let retry = 1000;

  const open = () => {
    if (closed) return;
    const proto = location.protocol === "https:" ? "wss" : "ws";
    sock = new WebSocket(`${proto}://${location.host}/api/events`);
    sock.onopen = () => {
      retry = 1000;
    };
    sock.onmessage = (m) => {
      try {
        onEvent(JSON.parse(m.data) as PanelEvent);
      } catch {
        /* ignore malformed frame */
      }
    };
    sock.onclose = () => {
      if (closed) return;
      setTimeout(open, retry);
      retry = Math.min(retry * 2, 15000);
    };
  };

  open();
  return () => {
    closed = true;
    sock?.close();
  };
}
