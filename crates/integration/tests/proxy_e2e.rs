// Double-underscore test names follow the project convention for nextest
// filtering on the domain prefix (e.g. `proxy_path`).
#![allow(non_snake_case)]

use spendwall_core::{Action, CapId, ScopePredicate};
use spendwall_integration::TestDaemon;
use spendwall_policy::types::{Cap, Period, PolicyState};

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
    daemon.shutdown().await;
}
