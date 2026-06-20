// Double-underscore test names follow the project convention for nextest
// filtering on the domain prefix (e.g. `proxy_path`).
#![allow(non_snake_case)]

use spendwall_core::{Action, CapId, ScopePredicate};
use spendwall_integration::TestDaemon;
use spendwall_policy::types::{Cap, Period, PolicyState};

/// Poll `pool` for a row with the given `outcome` column value.
/// Blocks up to `deadline`; returns `None` on timeout.
/// Mirrors `wait_for_outcome` in `crates/proxy/src/anthropic_tests.rs`; the two
/// can't share an extracted helper because they live in different test crates.
async fn wait_for_audit_outcome(
    pool: &spendwall_audit::AuditPool,
    outcome: &str,
    deadline: std::time::Duration,
) -> Option<(String, String, String, String)> {
    let start = std::time::Instant::now();
    loop {
        let row: Option<(String, String, String, String)> = sqlx::query_as(
            "SELECT outcome, decision, binding_caps, provider FROM spend_events WHERE outcome = ? LIMIT 1",
        )
        .bind(outcome)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if row.is_some() {
            return row;
        }
        if start.elapsed() >= deadline {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn proxy_path__exceeds_cap_returns_402_with_appeal_url() {
    let daemon = TestDaemon::start().await.unwrap();

    // Inject a tight cap via the policy actor.
    let cap = Cap {
        id: CapId::parse("daily-tight").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(86_400)),
        limit_cents: 1,
        action: Action::Block,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    };
    daemon
        .state
        .policy
        .replace_state(PolicyState { caps: vec![cap], kill_switch_global: false })
        .await
        .unwrap();

    let url = format!("{}/v1/messages", daemon.proxy_url());
    let resp = reqwest::Client::new()
        .post(&url)
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-int")
        .body(
            r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 402);
    let v: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["type"], "spendwall_blocked");
    assert_eq!(v["error"]["cap_id"], "daily-tight");
    assert!(v["error"]["projected_cents"].is_i64());
    assert_eq!(v["error"]["limit_cents"], 1);
    assert!(
        v["error"]["appeal_url"].as_str().unwrap().contains("daily-tight"),
        "appeal_url should reference cap id, got {:?}",
        v["error"]["appeal_url"]
    );

    // Verify the cap_blocked audit row was emitted (closes Plan-2 gap).
    let row = wait_for_audit_outcome(&daemon.pool, "cap_blocked", std::time::Duration::from_millis(500))
        .await
        .expect("cap_blocked audit row should exist after blocked decision");
    let (_outcome, decision, binding_caps, provider) = row;
    assert_eq!(decision, "blocked");
    assert_eq!(provider, "anthropic");
    let caps: Vec<String> = serde_json::from_str(&binding_caps).unwrap();
    assert_eq!(caps, vec!["daily-tight"]);

    daemon.shutdown().await;
}

#[tokio::test]
async fn proxy_path__upstream_unreachable_returns_502_no_audit_drop() {
    let daemon = TestDaemon::start().await.unwrap();
    let url = format!("{}/v1/messages", daemon.proxy_url());
    let resp = reqwest::Client::new()
        .post(&url)
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-int")
        .body(
            r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#,
        )
        .send()
        .await
        .unwrap();
    // upstream_anthropic = http://127.0.0.1:1 in TestDaemon — connection refused → 502.
    assert_eq!(resp.status().as_u16(), 502);

    // Verify the upstream_unreachable audit row was emitted (closes Plan-2 gap).
    let row =
        wait_for_audit_outcome(&daemon.pool, "upstream_unreachable", std::time::Duration::from_millis(500))
            .await
            .expect("upstream_unreachable audit row should exist after 502");
    let (_outcome, decision, _binding_caps, provider) = row;
    assert_eq!(decision, "allowed");
    assert_eq!(provider, "anthropic");

    daemon.shutdown().await;
}
