use std::time::Duration;

#[derive(Clone)]
pub struct CountConfig {
    pub usage_base: String,
    pub timeout: Duration,
    pub api_key: String,
}

pub async fn count_input_tokens(cfg: &CountConfig, body: &[u8]) -> usize {
    let client = match reqwest::Client::builder().timeout(cfg.timeout).build() {
        Ok(c) => c,
        Err(_) => return fallback(body),
    };
    let url = format!("{}/v1/messages/count_tokens", cfg.usage_base);
    let res = client
        .post(&url)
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
