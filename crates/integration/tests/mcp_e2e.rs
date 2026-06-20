//! End-to-end test for the `spendwall-mcp` binary. Spawns the server as a
//! child process, drives it via JSON-RPC over stdio, and asserts both
//! `tools/list` and `tools/call` work against a live `TestDaemon`.
//!
//! Why a real subprocess? rmcp's stdio transport binds to actual file
//! descriptors; we want to exercise that path (not mock around it) so any
//! framing regressions in `serve_server` would surface here.

#![allow(non_snake_case)]

use serde_json::{json, Value};
use spendwall_integration::TestDaemon;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

fn mcp_binary_path() -> std::path::PathBuf {
    let exe_name = if cfg!(windows) { "spendwall-mcp.exe" } else { "spendwall-mcp" };
    // Honor CARGO_TARGET_DIR if set; otherwise default to <workspace>/target.
    let target_dir =
        std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
            let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            p.pop(); // crates/integration → crates
            p.pop(); // crates → workspace root
            p.push("target");
            p
        });
    // cfg!(debug_assertions) holds when tests are built without --release.
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    target_dir.join(profile).join(exe_name)
}

struct McpProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl McpProc {
    async fn spawn(uds_path: &std::path::Path, bearer: &str) -> Self {
        let bin = mcp_binary_path();
        assert!(
            bin.exists(),
            "spendwall-mcp binary not built at {bin:?} — run `cargo build --bin spendwall-mcp` first"
        );
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.env("SPENDWALL_UDS_PATH", uds_path)
            .env("SPENDWALL_BEARER", bearer)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().expect("spawn spendwall-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self { child, stdin, stdout, next_id: 1 }
    }

    async fn send(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut bytes = serde_json::to_vec(&req).unwrap();
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await.unwrap();
        self.stdin.flush().await.unwrap();
        id
    }

    async fn send_notification(&mut self, method: &str, params: Value) {
        let req = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let mut bytes = serde_json::to_vec(&req).unwrap();
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn recv_response(&mut self, want_id: i64) -> Value {
        // Loop until we see a JSON-RPC response with the matching id.
        // Notifications and unrelated responses are skipped (the server may
        // emit progress notifications etc.).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if std::time::Instant::now() > deadline {
                panic!("timed out waiting for response id={want_id}");
            }
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(2), self.stdout.read_line(&mut line))
                .await
                .expect("read_line timed out")
                .expect("read_line io");
            if line.is_empty() {
                panic!("mcp child closed stdout before responding to id={want_id}");
            }
            let v: Value = match serde_json::from_str(line.trim()) {
                Ok(v) => v,
                Err(e) => panic!("invalid JSON from mcp: {line:?} ({e})"),
            };
            if v.get("id").and_then(Value::as_i64) == Some(want_id) {
                return v;
            }
        }
    }
}

impl Drop for McpProc {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn initialize(p: &mut McpProc) {
    let id = p
        .send(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "test-client", "version": "0.0.1"}
            }),
        )
        .await;
    let resp = p.recv_response(id).await;
    assert!(resp.get("result").is_some(), "initialize failed: {resp}");
    p.send_notification("notifications/initialized", json!({})).await;
}

#[tokio::test]
async fn mcp_e2e__lists_tools() {
    let d = TestDaemon::start().await.unwrap();
    let mut p = McpProc::spawn(&d.uds_path, &d.bearer).await;
    initialize(&mut p).await;

    let id = p.send("tools/list", json!({})).await;
    let resp = p.recv_response(id).await;
    let tools = resp["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"get_remaining_budget"), "tools listed: {names:?}");
    assert!(names.contains(&"get_spend_forecast"), "tools listed: {names:?}");
    assert!(names.contains(&"estimate_cost"), "tools listed: {names:?}");
    assert!(names.contains(&"request_preapproval"), "tools listed: {names:?}");

    drop(p);
    d.shutdown().await;
}

#[tokio::test]
async fn mcp_e2e__estimate_cost_round_trip_via_daemon() {
    let d = TestDaemon::start().await.unwrap();
    let mut p = McpProc::spawn(&d.uds_path, &d.bearer).await;
    initialize(&mut p).await;

    // claude-3-5-sonnet pricing seeded by TestDaemon: 300c/1M input, 1500c/1M output.
    // 1000 input -> ceil(1000*300/1_000_000) = ceil(0.3) = 1c.
    // 500 output -> ceil(500*1500/1_000_000) = ceil(0.75) = 1c. Total = 2c.
    let id = p
        .send(
            "tools/call",
            json!({
                "name": "estimate_cost",
                "arguments": {
                    "provider": "anthropic",
                    "model": "claude-3-5-sonnet-20241022",
                    "input_tokens": 1000,
                    "output_tokens": 500
                }
            }),
        )
        .await;
    let resp = p.recv_response(id).await;
    let content = &resp["result"]["content"][0]["text"];
    let text = content.as_str().expect("text content");
    let parsed: Value = serde_json::from_str(text).expect("estimate_cost result is JSON");
    assert_eq!(parsed["cents"], 2, "got {parsed}");

    drop(p);
    d.shutdown().await;
}

#[tokio::test]
async fn mcp_e2e__get_remaining_budget_round_trip_via_daemon() {
    use spendwall_core::{Action, CapId, ScopePredicate};
    use spendwall_policy::types::{Cap, Period, PolicyState};

    let d = TestDaemon::start().await.unwrap();
    d.state
        .policy
        .replace_state(PolicyState {
            caps: vec![Cap {
                id: CapId::parse("daily").unwrap(),
                action: Action::Block,
                scope: ScopePredicate::default(),
                period: Period(Duration::from_secs(86_400)),
                limit_cents: 10_000,
                alert_channels: vec![],
                reset: spendwall_policy::BudgetReset::Rolling,
                team_id: None,
            }],
            kill_switch_global: false,
        })
        .await
        .unwrap();

    let mut p = McpProc::spawn(&d.uds_path, &d.bearer).await;
    initialize(&mut p).await;

    let id = p.send("tools/call", json!({"name": "get_remaining_budget", "arguments": {}})).await;
    let resp = p.recv_response(id).await;
    let text = resp["result"]["content"][0]["text"].as_str().expect("text content");
    let parsed: Value = serde_json::from_str(text).expect("snapshot result is JSON");
    assert_eq!(parsed["caps"][0]["id"], "daily");
    assert_eq!(parsed["caps"][0]["remaining_cents"], 10_000);

    drop(p);
    d.shutdown().await;
}
