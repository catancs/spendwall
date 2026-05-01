use crate::ids::CapId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Alert,
    Block,
    RequireApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    ClientCancelled,
    UpstreamError,
    UpstreamUnreachable,
    KillSwitched,
    PolicyCheckSkipped,
    PolicyUnavailable,
    CapBlocked,
    ApprovalGranted,
    ApprovalDenied,
    ApprovalTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Proxy,
    SdkPython,
    SdkTs,
    Langchain,
    Mcp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allowed { alert_caps: Vec<CapId> },
    ApprovalRequired { approval_caps: Vec<CapId>, alert_caps: Vec<CapId> },
    Blocked { cap_id: CapId, projected_cents: i64, limit_cents: i64, alert_caps: Vec<CapId> },
}

impl Default for PolicyDecision {
    fn default() -> Self {
        Self::Allowed { alert_caps: Vec::new() }
    }
}

impl PolicyDecision {
    pub fn blocked(cap_id: CapId, projected_cents: i64, limit_cents: i64) -> Self {
        Self::Blocked { cap_id, projected_cents, limit_cents, alert_caps: Vec::new() }
    }
    pub fn with_alert(mut self, cap: CapId) -> Self {
        match &mut self {
            Self::Allowed { alert_caps }
            | Self::Blocked { alert_caps, .. }
            | Self::ApprovalRequired { alert_caps, .. } => {
                if !alert_caps.contains(&cap) {
                    alert_caps.push(cap);
                }
            }
        }
        self
    }
    pub fn with_approval_required(self, cap: CapId) -> Self {
        match self {
            Self::Allowed { alert_caps } => Self::ApprovalRequired { approval_caps: vec![cap], alert_caps },
            Self::ApprovalRequired { mut approval_caps, alert_caps } => {
                if !approval_caps.contains(&cap) {
                    approval_caps.push(cap);
                }
                Self::ApprovalRequired { approval_caps, alert_caps }
            }
            // Blocked is terminal: subsequent approval requirements are dropped
            // intentionally. Pinned by `decision_blocked_is_terminal_for_approval`.
            blocked @ Self::Blocked { .. } => blocked,
        }
    }
    pub fn alert_caps(&self) -> &[CapId] {
        match self {
            Self::Allowed { alert_caps }
            | Self::Blocked { alert_caps, .. }
            | Self::ApprovalRequired { alert_caps, .. } => alert_caps,
        }
    }
    pub fn approval_caps(&self) -> &[CapId] {
        match self {
            Self::ApprovalRequired { approval_caps, .. } => approval_caps,
            _ => &[],
        }
    }
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed { .. })
    }
    pub fn is_approval_required(&self) -> bool {
        matches!(self, Self::ApprovalRequired { .. })
    }
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }
}
