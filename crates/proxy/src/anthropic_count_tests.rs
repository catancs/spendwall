#![allow(non_snake_case)]
use super::anthropic_count::{count_input_tokens, CountConfig};
use std::time::Duration;
use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn count_input_tokens__anthropic_returns_count_from_api() {
    let upstream = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/messages/count_tokens"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "input_tokens": 142
        })))
        .mount(&upstream)
        .await;

    let body = br#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let cfg = CountConfig {
        client: reqwest::Client::new(),
        usage_base: upstream.uri(),
        timeout: Duration::from_millis(500),
        api_key: "sk-fake".into(),
    };
    let n = count_input_tokens(&cfg, body).await;
    assert_eq!(n, 142);
}

#[tokio::test]
async fn count_input_tokens__anthropic_falls_back_to_bytes_div_4_on_timeout() {
    let upstream = MockServer::start().await;
    Mock::given(matchers::any())
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(10)))
        .mount(&upstream)
        .await;

    let body = b"abcdefghijklmnopqrstuvwxyz0123456789"; // 36 bytes → 9 tokens fallback
    let cfg = CountConfig {
        client: reqwest::Client::new(),
        usage_base: upstream.uri(),
        timeout: Duration::from_millis(50),
        api_key: "sk-fake".into(),
    };
    let n = count_input_tokens(&cfg, body).await;
    assert_eq!(n, 9);
}
