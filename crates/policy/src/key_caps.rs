//! Materialize a virtual key's optional `[key.budget]` into a synthetic cap on
//! the `key_id` scope axis, folded into the same `PolicyState.caps` the engine
//! already evaluates. Per-key budgets then get optimistic-increment, most-
//! restrictive-wins, and kill-switch behavior for free, and surface in
//! `get_remaining_budget`/the dashboard like any other cap.
//!
//! Takes raw fields (not the auth-crate `KeyBudget`) so `policy` stays free of a
//! dependency on `auth` — mirroring `forecast_cap`. The daemon's `wire.rs`, which
//! depends on both crates, does the gluing.

use crate::types::{BudgetReset, Cap, Period, PolicyError};
use spendwall_core::{Action, CapId, ScopePredicate};

/// Build the synthetic per-key budget cap for `key_id`. Validates period/action/
/// limit and that `key_id` forms a usable cap id; returns an error (never panics)
/// on bad operator input so the daemon can abort startup with context rather than
/// silently dropping enforcement.
pub fn key_budget_cap(
    key_id: &str,
    period: &str,
    limit_cents: i64,
    action: &str,
) -> Result<Cap, PolicyError> {
    let period = Period::parse(period)?;
    let action = match action {
        "alert" => Action::Alert,
        "block" => Action::Block,
        "require_approval" => Action::RequireApproval,
        other => return Err(PolicyError::InvalidAction(other.to_string())),
    };
    if limit_cents <= 0 {
        return Err(PolicyError::InvalidLimit(limit_cents));
    }
    // `key_<id>` rather than the spec's `key:<id>`: CapId's charset forbids `:`
    // (it doubles as an input sanitizer on AgentId from untrusted requests).
    let id =
        CapId::parse(&format!("key_{key_id}")).map_err(|_| PolicyError::InvalidKeyId(key_id.to_string()))?;
    Ok(Cap {
        id,
        scope: ScopePredicate { key_id: Some(key_id.to_string()), ..Default::default() },
        period,
        limit_cents,
        action,
        alert_channels: vec![],
        // Per-key budgets reset on the rolling window, matching their existing
        // semantics; calendar resets are a caps.toml-only opt-in for now.
        reset: BudgetReset::Rolling,
        // Synthetic per-key budget caps carry no team_id: a key's team scope lives
        // on the KeyRecord, and these caps are never managed via the caps panel.
        team_id: None,
    })
}

#[cfg(test)]
#[path = "key_caps_tests.rs"]
mod key_caps_tests;
