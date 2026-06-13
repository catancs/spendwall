//! Bootstrap-token gate: a non-loopback (forwarded) setup request requires a
//! valid X-Bootstrap-Token; a loopback request does not.

use spendwall_integration::{DaemonOpts, TestDaemon};

async fn csrf(client: &reqwest::Client, base: &str) -> String {
    let v: serde_json::Value =
        client.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    v["csrf_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn forwarded_setup_requires_bootstrap_token() {
    // Trust loopback as a proxy so XFF is honored; install a known token.
    let d = TestDaemon::start_with(DaemonOpts {
        trusted_proxies: vec!["127.0.0.1/32".into()],
        bootstrap_token: Some("swb_correct".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let base = d.base_url();
    let client = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let token = csrf(&client, &base).await;
    let setup = format!("{base}/api/auth/setup");
    let body = serde_json::json!({"username": "admin", "password": "hunter2hunter2"});

    // Forwarded client (non-loopback) WITHOUT the token → 403.
    let r = client
        .post(&setup)
        .header("x-csrf-token", &token)
        .header("x-forwarded-for", "203.0.113.9")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403, "missing bootstrap token must be 403");

    // Forwarded client WITH the correct token → 200.
    let token = csrf(&client, &base).await;
    let r = client
        .post(&setup)
        .header("x-csrf-token", &token)
        .header("x-forwarded-for", "203.0.113.9")
        .header("x-bootstrap-token", "swb_correct")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "valid bootstrap token must succeed");

    d.shutdown().await;
}

#[tokio::test]
async fn loopback_setup_needs_no_token() {
    // Default daemon: no trusted proxies, no token. Loopback peer → exempt.
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let token = csrf(&client, &base).await;
    let r = client
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({"username": "admin", "password": "hunter2hunter2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "loopback setup must not require a token");
    d.shutdown().await;
}
