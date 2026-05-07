use crate::decision::{Outcome, Source};
use crate::ids::{AgentId, CapId, RequestId};
use crate::peer::PeerInfo;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpendEvent {
    pub request_id: RequestId,
    pub ts: DateTime<Utc>,
    pub agent_id: AgentId,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    pub estimated_cost_cents: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_cost_cents: Option<i64>,
    #[serde(default)]
    pub tags: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    #[serde(flatten)]
    pub spend: SpendEvent,
    pub decision_str: String,
    #[serde(default)]
    pub binding_caps: Vec<CapId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub outcome: Outcome,
    /// Peer-process info captured at UDS accept. `None` for events that
    /// arrived through a non-UDS path (Stripe webhooks, internal
    /// reconciliation jobs) or when peer-cred capture failed. Persisted
    /// to the audit DB and used for per-app grouping + per-app caps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerInfo>,
}
