#![cfg(unix)] // UDS-over-hyperlocal e2e is Unix-only (Windows transport is a named pipe)
//! End-to-end: a blocking POST /v1/approvals over the SDK UDS is unblocked by
//! a human resolving it through the panel API; and an unresolved request times
//! out. Exercises the shared approvals engine across sdk_api + panel.

use spendwall_integration::TestDaemon;
use std::time::Duration;

/// Minimal hyper-over-UDS POST so the test does not depend on the MCP binary.
async fn post_uds(
    socket: &std::path::Path,
    bearer: &str,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    use http_body_util::{BodyExt, Full};
    use hyperlocal::{UnixClientExt, Uri as UnixUri};
    let client = hyper_util::client::legacy::Client::unix();
    let uri: hyper::Uri = UnixUri::new(socket, path).into();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(Full::new(bytes::Bytes::from(serde_json::to_vec(&body).unwrap())))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn forwarded_preapproval_is_granted_by_human() {
    let d = TestDaemon::start().await.unwrap();
    let socket = d.sdk_socket().to_path_buf();
    let bearer = d.bearer().to_string();
    let base = d.base_url();
    let client = reqwest::Client::builder().cookie_store(true).build().unwrap();

    // Agent side: blocking pre-approval with a generous TTL.
    let socket2 = socket.clone();
    let bearer2 = bearer.clone();
    let agent = tokio::spawn(async move {
        post_uds(
            &socket2,
            &bearer2,
            "/v1/approvals",
            serde_json::json!({
                "agent_id": "agent-1",
                "requested_action": "deep research sweep",
                "estimated_cost_cents": 1250,
                "justification": "quarterly analysis",
                "ttl_seconds": 10
            }),
        )
        .await
    });

    // Human side: poll the panel until the pending row appears, then grant it.
    let csrf: serde_json::Value =
        client.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    let token = csrf["csrf_token"].as_str().unwrap().to_string();

    let approval_id = loop {
        let list: serde_json::Value =
            client.get(format!("{base}/api/approvals")).send().await.unwrap().json().await.unwrap();
        if let Some(row) = list["rows"].as_array().and_then(|a| a.first()) {
            break row["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let r = client
        .post(format!("{base}/api/approvals/{approval_id}/resolve"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "action": "granted" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "resolve should succeed");

    let (status, body) = agent.await.unwrap();
    assert_eq!(status, 200, "approval POST should return 200");
    assert_eq!(body["decision"], "granted");
    assert!(body["approval_id"].as_str().unwrap().starts_with("swa_"));

    d.shutdown().await;
}

#[tokio::test]
async fn unresolved_preapproval_times_out() {
    let d = TestDaemon::start().await.unwrap();
    let (status, body) = post_uds(
        d.sdk_socket(),
        d.bearer(),
        "/v1/approvals",
        serde_json::json!({
            "agent_id": "agent-1",
            "requested_action": "thing",
            "estimated_cost_cents": 100,
            "ttl_seconds": 1
        }),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["decision"], "timeout");
    d.shutdown().await;
}
