use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PanelEvent {
    Heartbeat,
    SpendObserved {
        agent_id: String,
        cost_cents: i64,
    },
    KillSwitchChanged {
        on: bool,
        reason: String,
    },
    ApprovalCreated {
        approval_id: String,
    },
    ApprovalResolved {
        approval_id: String,
        decision: String,
    },
    /// A budget draw against a granted pre-approval (consume-later
    /// enforcement). `remaining_cents` is the post-draw balance so the UI
    /// can decrement in place without a refetch.
    ApprovalConsumed {
        approval_id: String,
        remaining_cents: i64,
    },
    /// A spend anomaly was detected. `kind` is "event_cost" | "daily_spend",
    /// `severity` is "info" | "warning" | "critical".
    ///
    /// NOTE: the Rust field is `kind` but it serializes as `anomaly_kind`
    /// on the wire — the enum's serde discriminator is already `tag = "kind"`,
    /// so an internal field literally named `kind` collides with it. The rename
    /// keeps the frozen `{"kind": "anomaly_detected", ...}` envelope intact.
    AnomalyDetected {
        agent_id: String,
        #[serde(rename = "anomaly_kind")]
        kind: String,
        severity: String,
    },
}

#[derive(Clone)]
pub struct PanelEventSender(pub broadcast::Sender<PanelEvent>);

impl PanelEventSender {
    pub fn new() -> Self {
        Self(broadcast::channel(1024).0)
    }
    pub fn send(&self, ev: PanelEvent) {
        let _ = self.0.send(ev);
    }
    pub fn subscribe(&self) -> broadcast::Receiver<PanelEvent> {
        self.0.subscribe()
    }
}

impl Default for PanelEventSender {
    fn default() -> Self {
        Self::new()
    }
}

pub async fn ws_handler(State(s): State<crate::AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |sock| serve_ws(sock, s.events.subscribe()))
}

async fn serve_ws(mut sock: WebSocket, mut rx: broadcast::Receiver<PanelEvent>) {
    while let Ok(ev) = rx.recv().await {
        let payload = match serde_json::to_string(&ev) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if sock.send(Message::Text(payload.into())).await.is_err() {
            break;
        }
    }
}
