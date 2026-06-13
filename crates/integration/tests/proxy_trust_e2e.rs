//! Trust-core E2E: with loopback trusted as a proxy, the daemon attributes the
//! request to the forwarded client IP (rate-limit keying) and sets the Secure
//! cookie flag from X-Forwarded-Proto. A daemon that trusts nothing ignores XFF.

use spendwall_integration::{DaemonOpts, TestDaemon};

async fn csrf(client: &reqwest::Client, base: &str) -> String {
    let v: serde_json::Value =
        client.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    v["csrf_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn secure_cookie_set_when_forwarded_proto_https() {
    let d = TestDaemon::start_with(DaemonOpts {
        trusted_proxies: vec!["127.0.0.1/32".into()],
        bootstrap_token: Some("swb_t".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let base = d.base_url();
    let client = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let token = csrf(&client, &base).await;

    let r = client
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &token)
        .header("x-forwarded-for", "203.0.113.9")
        .header("x-forwarded-proto", "https")
        .header("x-bootstrap-token", "swb_t")
        .json(&serde_json::json!({"username": "admin", "password": "hunter2hunter2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let set_cookie = r.headers().get("set-cookie").unwrap().to_str().unwrap();
    assert!(set_cookie.contains("Secure"), "Secure flag must be set under XFP=https: {set_cookie}");

    d.shutdown().await;
}

#[tokio::test]
async fn rate_limit_keys_on_forwarded_client_ip() {
    // Trust loopback; create an admin via loopback setup (no XFF → loopback ip).
    let d = TestDaemon::start_with(DaemonOpts {
        trusted_proxies: vec!["127.0.0.1/32".into()],
        bootstrap_token: None,
        ..Default::default()
    })
    .await
    .unwrap();
    let base = d.base_url();
    let admin = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let token = csrf(&admin, &base).await;
    let s = admin
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({"username": "alice", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();
    assert_eq!(s.status().as_u16(), 200);

    let login = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let login_url = format!("{base}/api/auth/login");

    // Exhaust the limiter for forwarded client A (5 failures → 6th is 429).
    for i in 0..5 {
        let t = csrf(&login, &base).await;
        let r = login
            .post(&login_url)
            .header("x-csrf-token", &t)
            .header("x-forwarded-for", "203.0.113.10")
            .json(&serde_json::json!({"username": "alice", "password": "wrong"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 401, "failure {i} should be 401");
    }
    let t = csrf(&login, &base).await;
    let blocked = login
        .post(&login_url)
        .header("x-csrf-token", &t)
        .header("x-forwarded-for", "203.0.113.10")
        .json(&serde_json::json!({"username": "alice", "password": "wrong"}))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status().as_u16(), 429, "client A should now be locked out");

    // A DIFFERENT forwarded client is unaffected — proves keying on XFF, not peer.
    let t = csrf(&login, &base).await;
    let other = login
        .post(&login_url)
        .header("x-csrf-token", &t)
        .header("x-forwarded-for", "203.0.113.11")
        .json(&serde_json::json!({"username": "alice", "password": "wrong"}))
        .send()
        .await
        .unwrap();
    assert_eq!(other.status().as_u16(), 401, "client B must not inherit A's lockout");

    d.shutdown().await;
}

#[tokio::test]
async fn untrusted_daemon_ignores_forwarded_for() {
    // No trusted proxies: XFF is ignored, peer (loopback) is the key. Two
    // different XFF values share the SAME loopback bucket.
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let admin = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let token = csrf(&admin, &base).await;
    admin
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({"username": "alice", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();

    let c = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let url = format!("{base}/api/auth/login");
    // 5 failures with VARYING XFF — all keyed to loopback because XFF is ignored.
    for i in 0..5 {
        let t = csrf(&c, &base).await;
        let r = c
            .post(&url)
            .header("x-csrf-token", &t)
            .header("x-forwarded-for", format!("198.51.100.{i}"))
            .json(&serde_json::json!({"username": "alice", "password": "wrong"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 401);
    }
    let t = csrf(&c, &base).await;
    let blocked = c
        .post(&url)
        .header("x-csrf-token", &t)
        .header("x-forwarded-for", "198.51.100.99")
        .json(&serde_json::json!({"username": "alice", "password": "wrong"}))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status().as_u16(), 429, "untrusted XFF must not create independent buckets");

    d.shutdown().await;
}
