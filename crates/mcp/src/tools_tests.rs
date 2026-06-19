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
    // claude-3-5-sonnet pricing: 300c / 1M input, 1500c / 1M output.
    // 1000 input  -> ceil(1000*300/1_000_000)  = ceil(0.3)  = 1c.
    // 500 output  -> ceil(500*1500/1_000_000)  = ceil(0.75) = 1c.
    // Total = 2c.
    let client = FakeSnapshotClient::with_pricing_for("anthropic", "claude-3-5-sonnet-20241022", 300, 1500);
    let out = handle_estimate_cost(&client, "anthropic", "claude-3-5-sonnet-20241022", 1000, Some(500))
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let cents = parsed["cents"].as_i64().unwrap();
    assert_eq!(cents, 2, "got {cents}");
}

#[tokio::test]
async fn handle_estimate_cost__zero_output_when_unspecified() {
    let client = FakeSnapshotClient::with_pricing_for("openai", "gpt-4o", 250, 1000);
    let out = handle_estimate_cost(&client, "openai", "gpt-4o", 1000, None).await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let cents = parsed["cents"].as_i64().unwrap();
    // 1000 input @ 250c/1M = ceil(1000*250/1_000_000) = ceil(0.25) = 1c, no
    // output tokens => 1c total.
    assert_eq!(cents, 1);
}

#[tokio::test]
async fn handle_estimate_cost__unknown_model_returns_unsupported() {
    let client = FakeSnapshotClient::empty();
    let res = handle_estimate_cost(&client, "anthropic", "claude-future-9000", 100, None).await;
    assert!(matches!(res, Err(ToolError::UnknownModel { .. })));
}

// ---------------------------------------------------------------------------
// HTTP (SSE) transport: the SAME `ServerHandler` that backs stdio also backs
// the SSE server. `run_http` only differs from this setup by (a) requiring a
// live UDS and (b) wrapping a real `UdsSnapshotClient` — so we exercise the
// shared handler + the rmcp SSE server wiring directly with the fake client.
// ---------------------------------------------------------------------------

use super::server::SpendwallMcpService;
use rmcp::{transport::SseServer, ServerHandler};
use std::sync::Arc;

#[test]
fn http_handler__exposes_the_four_tools() {
    // The handler that `run_http` serves is the same `SpendwallMcpService`
    // used by `run_stdio`; tool descriptors must not diverge by transport.
    let svc = SpendwallMcpService::new(Arc::new(FakeSnapshotClient::empty()), "test-agent".into());
    let info = svc.get_info();
    assert!(info.capabilities.tools.is_some(), "tools capability must be advertised");

    let names: Vec<String> =
        SpendwallMcpService::tool_descriptors().into_iter().map(|t| t.name.to_string()).collect();
    for expected in ["get_remaining_budget", "get_spend_forecast", "estimate_cost", "request_preapproval"] {
        assert!(names.contains(&expected.to_string()), "missing tool {expected}: {names:?}");
    }
}

#[tokio::test]
async fn http_server__binds_and_serves_sse_endpoint_handshake() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Mirror `run_http`'s server construction (minus the live-UDS guard), then
    // prove the HTTP MCP server actually accepts a TCP connection and emits the
    // SSE `endpoint` event — i.e. the transport is real, not a dead flag.
    //
    // rmcp's `SseServer::serve` does not surface the OS-assigned port, so we
    // can't bind `:0` and read it back. Reserve a concrete free port (drop the
    // probe listener so rmcp can rebind it) — standard test pattern, small TOCTOU.
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("reserve free port");
    let addr = probe.local_addr().expect("probe local_addr");
    drop(probe);

    let svc = SpendwallMcpService::new(Arc::new(FakeSnapshotClient::empty()), "test-agent".into());
    let sse = SseServer::serve(addr).await.expect("bind SSE server");
    let ct = sse.with_service(move || svc.clone());

    // Raw HTTP/1.1 GET /sse — read until the SSE `endpoint` event arrives.
    // `serve` binds the listener before returning, but the axum accept loop is
    // spawned; retry briefly so the test isn't flaky on scheduler timing.
    let mut stream = {
        let mut attempt = None;
        for _ in 0..50 {
            match tokio::net::TcpStream::connect(addr).await {
                Ok(s) => {
                    attempt = Some(s);
                    break;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
            }
        }
        attempt.expect("connect to SSE server within retry budget")
    };
    stream
        .write_all(
            format!("GET /sse HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n").as_bytes(),
        )
        .await
        .expect("write GET /sse");

    let mut buf = vec![0u8; 4096];
    let mut seen = String::new();
    // The server writes the status line, headers, then the first SSE event
    // (`event: endpoint`) immediately on connect. Read a couple of chunks.
    for _ in 0..8 {
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf))
            .await
            .expect("read did not time out")
            .expect("read from SSE stream");
        if read == 0 {
            break;
        }
        seen.push_str(&String::from_utf8_lossy(&buf[..read]));
        if seen.contains("endpoint") {
            break;
        }
    }

    assert!(seen.contains("200 OK"), "expected 200 status, got:\n{seen}");
    assert!(seen.contains("text/event-stream"), "expected SSE content-type, got:\n{seen}");
    assert!(seen.contains("event: endpoint"), "expected SSE endpoint handshake event, got:\n{seen}");

    ct.cancel();
}
