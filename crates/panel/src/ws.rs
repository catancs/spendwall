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

pub async fn ws_handler(
    State(s): State<crate::AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    // Tier 2 §6.2: the live stream is a read surface — capture the subscriber's
    // team scope at connect time so each event is filtered per their team set.
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    // Snapshot the agent→team map at connect. Assignments change rarely and a
    // long-lived socket reconnecting picks up changes; refreshing per-event
    // would add a DB hit to the hot broadcast path. Empty on a query error
    // (fail closed: a non-admin then sees only events for explicitly-known
    // agents, never another team's spend).
    let assignments = s.teams.agent_assignments().await.unwrap_or_default();
    upgrade.on_upgrade(move |sock| serve_ws(sock, s.events.subscribe(), scope, assignments))
}

/// Whether an event for `agent_id` is visible to a subscriber with `scope`.
/// `agent_id` is `None` for control-plane events (kill-switch, approvals,
/// heartbeat) that carry no agent — those are always forwarded (they are not
/// per-team spend data; the mutations behind them are separately authz'd).
fn event_visible(
    scope: &spendwall_audit::TeamScope,
    assignments: &std::collections::HashMap<String, i64>,
    agent_id: Option<&str>,
) -> bool {
    match scope {
        spendwall_audit::TeamScope::Admin => true,
        spendwall_audit::TeamScope::Teams(team_ids) => match agent_id {
            // Spend/anomaly events: visible only if the agent maps to one of the
            // subscriber's teams. An unassigned agent (no row) → admin-only.
            Some(a) => assignments.get(a).is_some_and(|t| team_ids.contains(t)),
            // Control-plane events carry no agent — always forwarded.
            None => true,
        },
    }
}

/// The agent this event is attributable to, if any. Only spend/anomaly events
/// carry an agent; control-plane events return `None` (always forwarded).
fn event_agent(ev: &PanelEvent) -> Option<&str> {
    match ev {
        PanelEvent::SpendObserved { agent_id, .. } => Some(agent_id),
        PanelEvent::AnomalyDetected { agent_id, .. } => Some(agent_id),
        _ => None,
    }
}

async fn serve_ws(
    mut sock: WebSocket,
    mut rx: broadcast::Receiver<PanelEvent>,
    scope: spendwall_audit::TeamScope,
    assignments: std::collections::HashMap<String, i64>,
) {
    while let Ok(ev) = rx.recv().await {
        // Tier 2 §6.2: drop events the subscriber's team scope can't see BEFORE
        // serializing/sending, so a member/viewer never receives another team's
        // (or an unassigned agent's) spend on the live stream.
        if !event_visible(&scope, &assignments, event_agent(&ev)) {
            continue;
        }
        let payload = match serde_json::to_string(&ev) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if sock.send(Message::Text(payload.into())).await.is_err() {
            break;
        }
    }
}
