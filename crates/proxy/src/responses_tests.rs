use super::responses::blocked_402;
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use spendwall_core::CapId;

#[tokio::test]
async fn blocked_402_carries_structured_body() {
    let resp = blocked_402(
        CapId::parse("daily-cap").unwrap(),
        12_500,
        10_000,
        "https://spendwall.local/appeal/daily-cap".into(),
    )
    .into_response();
    assert_eq!(resp.status(), 402);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["type"], "spendwall_blocked");
    assert_eq!(v["error"]["cap_id"], "daily-cap");
    assert_eq!(v["error"]["projected_cents"], 12_500);
    assert_eq!(v["error"]["limit_cents"], 10_000);
    assert!(v["error"]["appeal_url"].as_str().unwrap().contains("daily-cap"));
}
