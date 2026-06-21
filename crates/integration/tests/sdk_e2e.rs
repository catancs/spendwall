#![cfg(unix)]
// UDS-over-hyperlocal e2e is Unix-only (Windows transport is a named pipe)
// Double-underscore test names follow the project convention for nextest
// filtering on the domain prefix (e.g. `sdk_path`).
#![allow(non_snake_case)]

use hyperlocal::Uri as UnixUri;
use spendwall_integration::TestDaemon;

async fn unix_post(
    uds: &std::path::Path,
    path: &'static str,
    body: serde_json::Value,
    bearer: &str,
) -> hyper::Response<hyper::body::Incoming> {
    let client: hyper_util::client::legacy::Client<
        hyperlocal::UnixConnector,
        http_body_util::Full<bytes::Bytes>,
    > = {
        use hyperlocal::UnixClientExt;
        hyper_util::client::legacy::Client::unix()
    };
    let url: hyper::Uri = UnixUri::new(uds, path).into();
    let payload = serde_json::to_vec(&body).unwrap();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(url)
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(payload)))
        .unwrap();
    client.request(req).await.unwrap()
}

#[tokio::test]
async fn sdk_path__observe_is_fire_and_forget_and_idempotent() {
    let d = TestDaemon::start().await.unwrap();
    let body = serde_json::json!({
        "agent_id":"a-int","provider":"openai","model":"gpt-4o",
        "source":"sdk_python","input_tokens":10,"output_tokens":4,
        "estimated_cost_cents":3,"actual_cost_cents":3,
        "decision":"allowed","binding_caps":[],"tags":{},
        "request_id":"swr_int","duration_ms":15,"outcome":"success"
    });
    let r1 = unix_post(&d.uds_path, "/v1/spend/observe", body.clone(), &d.bearer).await;
    assert_eq!(r1.status(), 204);
    // Repeating with the same payload (and same request_id) must be safe.
    let r2 = unix_post(&d.uds_path, "/v1/spend/observe", body, &d.bearer).await;
    assert_eq!(r2.status(), 204);
    d.shutdown().await;
}

#[tokio::test]
async fn sdk_path__enforce_blocks_with_typed_response() {
    use spendwall_core::{Action, CapId, ScopePredicate};
    use spendwall_policy::types::{Cap, Period, PolicyState};

    let d = TestDaemon::start().await.unwrap();
    let cap = Cap {
        id: CapId::parse("sdk-tight").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(3600)),
        limit_cents: 1,
        action: Action::Block,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    };
    d.state.policy.replace_state(PolicyState { caps: vec![cap], kill_switch_global: false }).await.unwrap();

    let body = serde_json::json!({
        "agent_id":"a","provider":"openai","model":"gpt-4o",
        "estimated_cost_cents":50,"tags":{}
    });
    let resp = unix_post(&d.uds_path, "/v1/policy/check", body, &d.bearer).await;
    assert_eq!(resp.status(), 200);
    let bytes = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["decision"], "blocked");
    assert_eq!(v["cap_id"], "sdk-tight");
    assert!(v["projected_cents"].is_i64());
    assert_eq!(v["limit_cents"], 1);
    d.shutdown().await;
}

#[tokio::test]
async fn sdk_path__bearer_unauthorized_returns_401() {
    let d = TestDaemon::start().await.unwrap();
    let body = serde_json::json!({
        "agent_id":"a","provider":"openai","model":"gpt-4o",
        "estimated_cost_cents":1,"tags":{}
    });
    let resp = unix_post(&d.uds_path, "/v1/policy/check", body, "swk_wrong").await;
    assert_eq!(resp.status(), 401);
    d.shutdown().await;
}
