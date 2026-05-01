// Double-underscore test names follow the project convention for nextest
// filtering on the domain prefix (e.g. `kill_switch`).
#![allow(non_snake_case)]

use spendwall_core::AgentId;
use spendwall_integration::TestDaemon;

#[tokio::test]
async fn kill_switch__cancels_in_flight_within_250ms() {
    let d = TestDaemon::start().await.unwrap();

    // Take a token snapshot for an agent.
    let agent = AgentId::parse("agent-kill").unwrap();
    let token = d.state.kill_switch.token_for(&agent);
    assert!(!token.is_cancelled());

    // Fire via the panel API with a CSRF token.
    let csrf = d.state.csrf.issue();
    let url = format!("{}/api/kill_switch", d.base_url());
    let started = std::time::Instant::now();
    let resp = reqwest::Client::new()
        .post(&url)
        .header("origin", "http://localhost")
        .header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope":"agent:agent-kill","on":true,"reason":"test"}))
        .send()
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(resp.status(), 200);
    assert!(token.is_cancelled());
    assert!(
        elapsed < std::time::Duration::from_millis(250),
        "kill-switch latency {elapsed:?} exceeded 250ms budget",
    );
    d.shutdown().await;
}
