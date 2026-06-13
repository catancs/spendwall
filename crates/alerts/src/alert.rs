//! Alert envelope — typed wrapper carried across `Transport::deliver`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    CapAlert,
    CapBlocked,
    KillSwitchToggled,
    DriftDetected,
    ApprovalRequested,
    SpendAnomaly,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Alert {
    pub ts: DateTime<Utc>,
    pub kind: AlertKind,
    pub severity: Severity,
    /// Free-form structured payload — transport-specific renderers extract
    /// what they need. Minimum convention: must contain `"agent_id"` and
    /// `"message"` strings for human-readable rendering.
    pub payload: serde_json::Value,
}

impl Alert {
    pub fn agent_id(&self) -> Option<&str> {
        self.payload.get("agent_id").and_then(|v| v.as_str())
    }
    pub fn message(&self) -> Option<&str> {
        self.payload.get("message").and_then(|v| v.as_str())
    }
}

impl std::fmt::Display for AlertKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            AlertKind::CapAlert => "Cap Alert",
            AlertKind::CapBlocked => "Cap Blocked",
            AlertKind::KillSwitchToggled => "Kill Switch Toggled",
            AlertKind::DriftDetected => "Drift Detected",
            AlertKind::ApprovalRequested => "Approval Requested",
            AlertKind::SpendAnomaly => "Spend Anomaly",
        };
        f.write_str(s)
    }
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Severity::Info => "Info",
            Severity::Warning => "Warning",
            Severity::Critical => "Critical",
        };
        f.write_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn alert_kind_display_is_human_readable() {
        assert_eq!(AlertKind::CapAlert.to_string(), "Cap Alert");
        assert_eq!(AlertKind::KillSwitchToggled.to_string(), "Kill Switch Toggled");
        assert_eq!(AlertKind::SpendAnomaly.to_string(), "Spend Anomaly");
        assert_eq!(Severity::Critical.to_string(), "Critical");
    }

    #[test]
    fn alert_round_trip_json() {
        let a = Alert {
            ts: DateTime::parse_from_rfc3339("2026-05-02T12:00:00Z").unwrap().with_timezone(&Utc),
            kind: AlertKind::CapBlocked,
            severity: Severity::Critical,
            payload: json!({ "agent_id": "a1", "message": "daily cap exceeded" }),
        };
        let s = serde_json::to_string(&a).unwrap();
        let back: Alert = serde_json::from_str(&s).unwrap();
        assert_eq!(a, back);
        assert_eq!(back.agent_id(), Some("a1"));
        assert_eq!(back.message(), Some("daily cap exceeded"));
    }
}
