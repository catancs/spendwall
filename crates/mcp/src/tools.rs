//! Read-only MCP tool handlers backing `get_remaining_budget` and
//! `estimate_cost`. Pure logic — wire framing (rmcp ServerHandler) lives in
//! `super::server`.
//!
//! Both handlers return their result as a JSON string so they can be
//! wrapped 1:1 in an MCP `CallToolResult::success([Content::text(...)])` by
//! the rmcp transport. This keeps the contract identical regardless of
//! whether the daemon is reachable or not.

use crate::client::{PriceRow, ReqApproval, SnapshotClient};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ToolError {
    /// Daemon unreachable, returned non-2xx, or returned malformed JSON.
    /// The wrapped string is suitable for surfacing to the agent — it's
    /// intentionally not structured because clients have no need to switch
    /// on subtypes here.
    #[error("daemon error: {0}")]
    Daemon(String),

    /// Caller asked to estimate cost for a (provider, model) pair that is
    /// not in the pricing table. Distinct from `Daemon` so MCP callers can
    /// surface a friendlier message ("model not yet priced").
    #[error("unknown_model: {provider}/{model}")]
    UnknownModel { provider: String, model: String },
}

/// MCP `get_remaining_budget` tool: returns the snapshot JSON unmodified.
///
/// `agent_id` is reserved for future per-agent scoping; in M1 the snapshot
/// is global so the parameter is accepted but ignored. Returns the raw
/// JSON string so the caller can drop it straight into a `Content::text`.
pub async fn handle_get_remaining_budget<C: SnapshotClient + ?Sized>(
    client: &C,
    _agent_id: Option<&str>,
) -> Result<String, ToolError> {
    let snap = client.snapshot().await.map_err(|e| ToolError::Daemon(e.to_string()))?;
    Ok(snap.to_string())
}

/// MCP `get_spend_forecast` tool: returns the per-cap forecast JSON unmodified.
///
/// The daemon computes the forecast (trailing run-rate + time-to-breach) from
/// its policy snapshot at `GET /v1/policy/forecast`; this tool proxies it so a
/// cost-aware agent can check whether it is on track to breach a budget before a
/// large run. Returns the raw JSON string for a 1:1 `Content::text` wrap.
pub async fn handle_get_spend_forecast<C: SnapshotClient + ?Sized>(client: &C) -> Result<String, ToolError> {
    let forecast = client.forecast().await.map_err(|e| ToolError::Daemon(e.to_string()))?;
    Ok(forecast.to_string())
}

/// MCP `estimate_cost` tool: computes ceil-1M cents for the given token
/// counts using the daemon's pricing table.
pub async fn handle_estimate_cost<C: SnapshotClient + ?Sized>(
    client: &C,
    provider: &str,
    model: &str,
    input_tokens: u64,
    output_tokens: Option<u64>,
) -> Result<String, ToolError> {
    let price = client
        .lookup_price(provider, model)
        .await
        .map_err(|e| ToolError::Daemon(e.to_string()))?
        .ok_or_else(|| ToolError::UnknownModel {
            provider: provider.to_string(),
            model: model.to_string(),
        })?;

    let cents = compute_cents(input_tokens, output_tokens.unwrap_or(0), price);
    let body = serde_json::json!({
        "provider": provider,
        "model": model,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens.unwrap_or(0),
        "cents": cents,
    });
    Ok(body.to_string())
}

/// Arguments to `handle_request_preapproval`, mirroring the tool schema.
#[derive(Debug, Clone)]
pub struct PreapprovalParams {
    pub requested_action: String,
    pub estimated_cost_usd: f64,
    pub justification: Option<String>,
    pub ttl_seconds: Option<u64>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub valid_for_seconds: Option<u64>,
}

/// MCP `request_preapproval` tool: ask a human to approve/deny a planned
/// spend before it happens.
///
/// Block until a human approves/denies a pre-approval, or the TTL elapses.
pub async fn handle_request_preapproval<C: SnapshotClient + ?Sized>(
    client: &C,
    agent_id: &str,
    params: PreapprovalParams,
) -> Result<String, ToolError> {
    if params.estimated_cost_usd.is_nan() || params.estimated_cost_usd < 0.0 {
        return Err(ToolError::Daemon("estimated_cost_usd must be >= 0".into()));
    }
    if let Some(v) = params.valid_for_seconds {
        if !(1..=86_400).contains(&v) {
            return Err(ToolError::Daemon("valid_for_seconds must be 1..=86400".into()));
        }
    }
    let cents = (params.estimated_cost_usd * 100.0).round() as i64;
    let req = ReqApproval {
        agent_id: agent_id.to_string(),
        requested_action: params.requested_action,
        estimated_cost_cents: cents,
        justification: params.justification,
        ttl_seconds: params.ttl_seconds.unwrap_or(300),
        provider: params.provider,
        model: params.model,
        valid_for_seconds: params.valid_for_seconds,
    };
    let out = client.request_approval(req).await.map_err(|e| ToolError::Daemon(e.to_string()))?;
    let body = serde_json::json!({ "decision": out.decision, "approval_id": out.approval_id });
    Ok(body.to_string())
}

/// Ceil-1M pricing: matches `ModelPrice::estimate_cents` semantics in the
/// config crate (cents per 1,000,000 tokens). Kept duplicated rather than
/// depending on `spendwall-config` from the MCP crate, because we want the
/// MCP runtime to be a thin shim over the SDK API and not pull in config
/// parsing / hot-reload machinery.
fn compute_cents(input_tokens: u64, output_tokens: u64, price: PriceRow) -> i64 {
    fn ceil_div_1m(tokens: u64, cents_per_1m: i64) -> i64 {
        if tokens == 0 || cents_per_1m <= 0 {
            return 0;
        }
        let p = cents_per_1m as u64;
        let n = tokens.saturating_mul(p);
        n.div_ceil(1_000_000) as i64
    }
    ceil_div_1m(input_tokens, price.input_cents_per_1m)
        + ceil_div_1m(output_tokens, price.output_cents_per_1m)
}

#[cfg(test)]
mod preapproval_tests {
    use super::*;
    use crate::client::FakeSnapshotClient;

    #[tokio::test]
    async fn request_preapproval_returns_decision_json() {
        let client = FakeSnapshotClient::with_approval("granted", "swa_test");
        let json = handle_request_preapproval(
            &client,
            "agent-1",
            PreapprovalParams {
                requested_action: "do thing".into(),
                estimated_cost_usd: 12.50,
                justification: None,
                ttl_seconds: Some(60),
                provider: None,
                model: None,
                valid_for_seconds: None,
            },
        )
        .await
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["decision"], "granted");
        assert_eq!(v["approval_id"], "swa_test");
    }
}
