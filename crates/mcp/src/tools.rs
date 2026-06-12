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

/// MCP `estimate_cost` tool: computes ceil-1k cents for the given token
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

/// MCP `request_preapproval` tool: ask a human to approve/deny a planned
/// spend before it happens.
///
/// Block until a human approves/denies a pre-approval, or the TTL elapses.
pub async fn handle_request_preapproval<C: SnapshotClient + ?Sized>(
    client: &C,
    agent_id: &str,
    requested_action: &str,
    estimated_cost_usd: f64,
    justification: Option<String>,
    ttl_seconds: Option<u64>,
) -> Result<String, ToolError> {
    // Reject negatives and NaN (NaN fails every ordered comparison).
    if estimated_cost_usd.is_nan() || estimated_cost_usd < 0.0 {
        return Err(ToolError::Daemon("estimated_cost_usd must be >= 0".into()));
    }
    let cents = (estimated_cost_usd * 100.0).round() as i64;
    let req = ReqApproval {
        agent_id: agent_id.to_string(),
        requested_action: requested_action.to_string(),
        estimated_cost_cents: cents,
        justification,
        ttl_seconds: ttl_seconds.unwrap_or(300),
    };
    let out = client.request_approval(req).await.map_err(|e| ToolError::Daemon(e.to_string()))?;
    let body = serde_json::json!({ "decision": out.decision, "approval_id": out.approval_id });
    Ok(body.to_string())
}

/// Ceil-1k pricing: matches `ModelPrice::estimate_cents` semantics in the
/// config crate. Kept duplicated rather than depending on `spendwall-config`
/// from the MCP crate, because we want the MCP runtime to be a thin shim
/// over the SDK API and not pull in config parsing / hot-reload machinery.
fn compute_cents(input_tokens: u64, output_tokens: u64, price: PriceRow) -> i64 {
    fn ceil_div_1k(tokens: u64, cents_per_1k: i64) -> i64 {
        if tokens == 0 || cents_per_1k <= 0 {
            return 0;
        }
        let p = cents_per_1k as u64;
        let n = tokens.saturating_mul(p);
        n.div_ceil(1000) as i64
    }
    ceil_div_1k(input_tokens, price.input_cents_per_1k)
        + ceil_div_1k(output_tokens, price.output_cents_per_1k)
}

#[cfg(test)]
mod preapproval_tests {
    use super::*;
    use crate::client::FakeSnapshotClient;

    #[tokio::test]
    async fn request_preapproval_returns_decision_json() {
        let client = FakeSnapshotClient::with_approval("granted", "swa_test");
        let json =
            handle_request_preapproval(&client, "agent-1", "do thing", 12.50, None, Some(60)).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["decision"], "granted");
        assert_eq!(v["approval_id"], "swa_test");
    }
}
