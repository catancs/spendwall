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

/// Crossing this fraction of a cap's limit_cents in a single request
/// triggers an "approaching" notification (alongside any other action
/// the cap takes). Chosen at 80% by convention: it gives operators
/// visibility well before a hard block while still being high enough
/// that quiet caps don't generate noise. Tunable via cap-level
/// override in a follow-up commit; the constant lives here so it's
/// discoverable from a single grep.
pub const APPROACHING_THRESHOLD_NUMER: i64 = 80;
pub const APPROACHING_THRESHOLD_DENOM: i64 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allowed {
        alert_caps: Vec<CapId>,
        /// Caps whose running window *just crossed* 80% of their limit
        /// because of this request. Distinct from `alert_caps`: alert is
        /// fired at 100% by `Action::Alert`; "approaching" is an early
        /// warning that fires for any cap regardless of action. The
        /// dispatcher should send a *different* notification template
        /// for these so operators can distinguish "spend cap warning"
        /// from "spend cap exceeded".
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approaching_caps: Vec<CapId>,
    },
    ApprovalRequired {
        approval_caps: Vec<CapId>,
        alert_caps: Vec<CapId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approaching_caps: Vec<CapId>,
    },
    Blocked {
        cap_id: CapId,
        projected_cents: i64,
        limit_cents: i64,
        alert_caps: Vec<CapId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approaching_caps: Vec<CapId>,
    },
}

impl Default for PolicyDecision {
    fn default() -> Self {
        Self::Allowed { alert_caps: Vec::new(), approaching_caps: Vec::new() }
    }
}

impl PolicyDecision {
    pub fn blocked(cap_id: CapId, projected_cents: i64, limit_cents: i64) -> Self {
        Self::Blocked {
            cap_id,
            projected_cents,
            limit_cents,
            alert_caps: Vec::new(),
            approaching_caps: Vec::new(),
        }
    }
    pub fn with_alert(mut self, cap: CapId) -> Self {
        match &mut self {
            Self::Allowed { alert_caps, .. }
            | Self::Blocked { alert_caps, .. }
            | Self::ApprovalRequired { alert_caps, .. } => {
                if !alert_caps.contains(&cap) {
                    alert_caps.push(cap);
                }
            }
        }
        self
    }
    pub fn with_approaching(mut self, cap: CapId) -> Self {
        match &mut self {
            Self::Allowed { approaching_caps, .. }
            | Self::Blocked { approaching_caps, .. }
            | Self::ApprovalRequired { approaching_caps, .. } => {
                if !approaching_caps.contains(&cap) {
                    approaching_caps.push(cap);
                }
            }
        }
        self
    }
    pub fn with_approval_required(self, cap: CapId) -> Self {
        match self {
            Self::Allowed { alert_caps, approaching_caps } => {
                Self::ApprovalRequired { approval_caps: vec![cap], alert_caps, approaching_caps }
            }
            Self::ApprovalRequired { mut approval_caps, alert_caps, approaching_caps } => {
                if !approval_caps.contains(&cap) {
                    approval_caps.push(cap);
                }
                Self::ApprovalRequired { approval_caps, alert_caps, approaching_caps }
            }
            // Blocked is terminal: subsequent approval requirements are dropped
            // intentionally. Pinned by `decision_blocked_is_terminal_for_approval`.
            blocked @ Self::Blocked { .. } => blocked,
        }
    }
    pub fn alert_caps(&self) -> &[CapId] {
        match self {
            Self::Allowed { alert_caps, .. }
            | Self::Blocked { alert_caps, .. }
            | Self::ApprovalRequired { alert_caps, .. } => alert_caps,
        }
    }
    pub fn approaching_caps(&self) -> &[CapId] {
        match self {
            Self::Allowed { approaching_caps, .. }
            | Self::Blocked { approaching_caps, .. }
            | Self::ApprovalRequired { approaching_caps, .. } => approaching_caps,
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

/// Returns true iff `used + delta` crosses the approaching threshold
/// for the first time — i.e. `used` is strictly below the threshold
/// but `used + delta` is at or above it. Used by the policy evaluator
/// to fire an "approaching" notification on the request that crosses
/// 80%, but never again as the cap continues to fill toward 100%.
///
/// Math is in fixed-point integer arithmetic to avoid floating-point
/// rounding when the limit is a non-round number (e.g. $123.45 = 12345
/// cents). Ratio is `used / limit_cents`.
pub fn crosses_approaching(used: i64, delta: i64, limit_cents: i64) -> bool {
    if limit_cents <= 0 {
        return false;
    }
    let projected = used.saturating_add(delta);
    let was_below = used.saturating_mul(APPROACHING_THRESHOLD_DENOM)
        < limit_cents.saturating_mul(APPROACHING_THRESHOLD_NUMER);
    let now_at_or_above = projected.saturating_mul(APPROACHING_THRESHOLD_DENOM)
        >= limit_cents.saturating_mul(APPROACHING_THRESHOLD_NUMER);
    was_below && now_at_or_above
}
