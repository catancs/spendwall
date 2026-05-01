use spendwall_integration::TestDaemon;

#[tokio::test]
async fn init_then_panel_shows_zero_events() {
    let daemon = TestDaemon::start().await.unwrap();

    let url = format!("{}/api/auth/check", daemon.base_url());
    let auth: serde_json::Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert_eq!(auth["mode"], "open");
    assert_eq!(auth["user"], serde_json::Value::Null);

    let url = format!("{}/api/spend/period_total?since_minutes=60", daemon.base_url());
    let total: serde_json::Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert_eq!(total["total_cents"], 0);

    let url = format!("{}/api/spend/per_agent?since_minutes=60&limit=10", daemon.base_url());
    let rows: serde_json::Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert!(rows["rows"].as_array().unwrap().is_empty());

    let url = format!("{}/", daemon.base_url());
    let body = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(body.contains("Spendwall"));

    daemon.shutdown().await;
}
