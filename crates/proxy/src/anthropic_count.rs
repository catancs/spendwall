use std::time::Duration;

#[derive(Clone)]
pub struct CountConfig {
    pub client: reqwest::Client,
    pub usage_base: String,
    pub timeout: Duration,
    pub api_key: String,
}

impl CountConfig {
    /// Build a fresh shared HTTP client suitable for this config's `client` field.
    /// Callers wire this once at startup and reuse the resulting `CountConfig`
    /// across all pre-flight calls — rebuilding per call would re-allocate the
    /// connection pool and TLS state. Exposed as a helper so callers (the daemon
    /// binary, integration test harness) don't need their own `reqwest` dep.
    pub fn default_client() -> reqwest::Client {
        reqwest::Client::new()
    }
}

pub async fn count_input_tokens(cfg: &CountConfig, body: &[u8]) -> usize {
    let url = format!("{}/v1/messages/count_tokens", cfg.usage_base);
    let res = cfg
        .client
        .post(&url)
        .timeout(cfg.timeout)
        .header("x-api-key", &cfg.api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(body.to_vec())
        .send()
        .await;
    match res {
        Ok(r) if r.status().is_success() => match r.json::<CountResp>().await {
            Ok(c) => c.input_tokens.max(0) as usize,
            Err(_) => fallback(body),
        },
        _ => fallback(body),
    }
}

fn fallback(body: &[u8]) -> usize {
    body.len().div_ceil(4)
}

#[derive(serde::Deserialize)]
struct CountResp {
    input_tokens: i64,
}
