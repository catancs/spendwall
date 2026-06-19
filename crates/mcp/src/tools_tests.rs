//! Unit tests for the MCP tool handlers, exercised against the in-memory
//! `FakeSnapshotClient`. Naming uses double-underscore so nextest can filter
//! on the function under test (matches the convention from sdk_e2e).
#![allow(non_snake_case)]

use super::client::FakeSnapshotClient;
use super::tools::{handle_estimate_cost, handle_get_remaining_budget, handle_get_spend_forecast, ToolError};

#[tokio::test]
async fn handle_get_remaining_budget__returns_caps_with_remaining() {
    let client = FakeSnapshotClient::with_snapshot(serde_json::json!({
        "caps": [
            {"id":"daily","period":"1d","limit_cents":10000,"used_cents":2000,"remaining_cents":8000,"action":"block"}
        ],
        "kill_switch_global": false
    }));
    let out = handle_get_remaining_budget(&client, None).await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["caps"][0]["remaining_cents"], 8000);
    assert_eq!(parsed["caps"][0]["id"], "daily");
}

#[tokio::test]
async fn handle_get_remaining_budget__propagates_daemon_error() {
    let client = FakeSnapshotClient::failing("daemon down");
    let res = handle_get_remaining_budget(&client, None).await;
    assert!(matches!(res, Err(ToolError::Daemon(_))));
}

#[tokio::test]
async fn handle_get_spend_forecast__returns_forecast_rows_unmodified() {
    let client = FakeSnapshotClient::with_forecast(serde_json::json!({
        "rows": [
            {"id":"monthly","period":"30d","limit_cents":10000,"used_cents":7200,
             "remaining_cents":2800,"pct_used":0.72,"rate_cents_per_day":240,
             "eta_to_breach_secs":1008000,"status":"at_risk"}
        ]
    }));
    let out = handle_get_spend_forecast(&client).await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["rows"][0]["id"], "monthly");
    assert_eq!(parsed["rows"][0]["status"], "at_risk");
    assert_eq!(parsed["rows"][0]["eta_to_breach_secs"], 1_008_000);
}

#[tokio::test]
async fn handle_get_spend_forecast__propagates_daemon_error() {
    let client = FakeSnapshotClient::failing("daemon down");
    let res = handle_get_spend_forecast(&client).await;
    assert!(matches!(res, Err(ToolError::Daemon(_))));
}

#[tokio::test]
async fn handle_estimate_cost__returns_cents_using_pricing_table() {
    // claude-3-5-sonnet pricing: 300c / 1k input, 1500c / 1k output.
    // 1000 input -> ceil(1000*300/1000) = 300c.
    // 500 output -> ceil(500*1500/1000) = 750c.
    // Total = 1050c. (Plan-3 sample assertion was looser; keep ours exact.)
    let client = FakeSnapshotClient::with_pricing_for("anthropic", "claude-3-5-sonnet-20241022", 300, 1500);
    let out = handle_estimate_cost(&client, "anthropic", "claude-3-5-sonnet-20241022", 1000, Some(500))
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let cents = parsed["cents"].as_i64().unwrap();
    assert_eq!(cents, 1050, "got {cents}");
}

#[tokio::test]
async fn handle_estimate_cost__zero_output_when_unspecified() {
    let client = FakeSnapshotClient::with_pricing_for("openai", "gpt-4o", 250, 1000);
    let out = handle_estimate_cost(&client, "openai", "gpt-4o", 1000, None).await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let cents = parsed["cents"].as_i64().unwrap();
    // 1000 input @ 250c/1k = 250c, no output tokens => 250c total.
    assert_eq!(cents, 250);
}

#[tokio::test]
async fn handle_estimate_cost__unknown_model_returns_unsupported() {
    let client = FakeSnapshotClient::empty();
    let res = handle_estimate_cost(&client, "anthropic", "claude-future-9000", 100, None).await;
    assert!(matches!(res, Err(ToolError::UnknownModel { .. })));
}
