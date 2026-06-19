use serde::{Deserialize, Serialize};
use spendwall_core::{Action, CapId, ScopePredicate};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PolicyError {
    #[error("invalid period: {0}")]
    InvalidPeriod(String),
    #[error("invalid cap action: {0} (want alert|block|require_approval)")]
    InvalidAction(String),
    #[error("invalid budget limit_cents: {0} (must be > 0)")]
    InvalidLimit(i64),
    #[error("key id not usable as a cap id: {0} (allowed: a-z A-Z 0-9 _ -)")]
    InvalidKeyId(String),
    #[error("policy mailbox closed")]
    MailboxClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Period(#[serde(with = "humantime_serde")] pub Duration);

mod humantime_serde {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;
    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        let secs = d.as_secs();
        let out = if secs.is_multiple_of(86_400) {
            format!("{}d", secs / 86_400)
        } else if secs.is_multiple_of(3600) {
            format!("{}h", secs / 3600)
        } else {
            format!("{secs}s")
        };
        s.serialize_str(&out)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let s: String = Deserialize::deserialize(d)?;
        super::Period::parse(&s).map(|p| p.0).map_err(serde::de::Error::custom)
    }
}

impl Period {
    pub fn parse(s: &str) -> Result<Self, PolicyError> {
        let s = s.trim();
        let (num, unit) = s.split_at(s.len().saturating_sub(1));
        let n: u64 = num.parse().map_err(|_| PolicyError::InvalidPeriod(s.into()))?;
        let secs = match unit {
            "s" => n,
            "m" => n * 60,
            "h" => n * 3600,
            "d" => n * 86_400,
            _ => return Err(PolicyError::InvalidPeriod(s.into())),
        };
        Ok(Self(Duration::from_secs(secs)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cap {
    pub id: CapId,
    /// Defaulted so operators can omit `scope` for global caps that match
    /// every request (the canonical kill-switch / org-wide budget shape).
    /// `ScopePredicate::default()` returns all-`None` axes, which `matches`
    /// treats as no constraint.
    #[serde(default)]
    pub scope: ScopePredicate,
    pub period: Period,
    pub limit_cents: i64,
    pub action: Action,
    #[serde(default)]
    pub alert_channels: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PolicyState {
    pub caps: Vec<Cap>,
    pub kill_switch_global: bool,
}

/// Read-only projection of `PolicyState` plus running counters, suitable for
/// serialisation to MCP / panel clients. Built by the policy actor in response
/// to `PolicyCommand::Snapshot`. Field names are stable wire contract — they
/// are consumed by the MCP `get_remaining_budget` tool and by the panel UI.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SerializableSnapshot {
    pub caps: Vec<SerializableCap>,
    pub kill_switch_global: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SerializableCap {
    pub id: String,
    /// Human-readable period (e.g. `"1d"`, `"1h"`). Mirrors the on-disk
    /// representation used by `Period`'s humantime serde implementation.
    pub period: String,
    pub limit_cents: i64,
    pub used_cents: i64,
    pub remaining_cents: i64,
    /// Lower-snake-case action — `alert` / `block` / `require_approval`.
    pub action: String,
}
