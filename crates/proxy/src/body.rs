use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BodyError {
    #[error("body is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("body missing required `model` field")]
    MissingModel,
}

#[derive(Debug, Clone)]
pub struct RequestPreview {
    pub model: String,
    pub byte_len: usize,
    pub estimated_input_tokens: i64,
    /// `true` when the request body sets `"stream": true`. Routes the proxy
    /// through the SSE-passthrough branch instead of the buffered path.
    pub stream: bool,
}

#[derive(Deserialize)]
struct AnthropicReqShape {
    model: Option<String>,
    #[serde(default)]
    stream: bool,
}

#[derive(Deserialize)]
struct OpenAIReqShape {
    model: Option<String>,
    #[serde(default)]
    stream: bool,
}

pub fn extract_model_from_anthropic(body: &[u8]) -> Result<RequestPreview, BodyError> {
    let parsed: AnthropicReqShape = serde_json::from_slice(body)?;
    let model = parsed.model.ok_or(BodyError::MissingModel)?;
    // estimated_input_tokens is a placeholder; callers replace it with
    // estimate_input_tokens_anthropic() after this returns.
    Ok(RequestPreview {
        model,
        byte_len: body.len(),
        estimated_input_tokens: bytes_div4(body.len()),
        stream: parsed.stream,
    })
}

pub fn extract_model_from_openai(body: &[u8]) -> Result<RequestPreview, BodyError> {
    let parsed: OpenAIReqShape = serde_json::from_slice(body)?;
    let model = parsed.model.ok_or(BodyError::MissingModel)?;
    // estimated_input_tokens is a placeholder; callers replace it with
    // estimate_input_tokens_openai() after this returns.
    Ok(RequestPreview {
        model,
        byte_len: body.len(),
        estimated_input_tokens: bytes_div4(body.len()),
        stream: parsed.stream,
    })
}

/// bytes/4 fallback — used when no better estimate is available.
fn bytes_div4(byte_len: usize) -> i64 {
    let n = byte_len.div_ceil(4);
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub async fn estimate_input_tokens_anthropic(cfg: &crate::anthropic_count::CountConfig, body: &[u8]) -> i64 {
    let n = crate::anthropic_count::count_input_tokens(cfg, body).await;
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub fn estimate_input_tokens_openai(tk: &spendwall_config::TokenizerHandle, model: &str, text: &str) -> i64 {
    match tk.count_tokens(spendwall_config::ProviderTokenizer::OpenAI, model, text) {
        Ok(n) => i64::try_from(n).unwrap_or(i64::MAX),
        Err(_) => i64::try_from(text.len().div_ceil(4)).unwrap_or(i64::MAX),
    }
}

/// Inject `stream_options.include_usage: true` into an OpenAI chat-completions
/// request body when `stream` is `true` and the caller hasn't already set an
/// explicit `stream_options.include_usage` value. The injection is required
/// for the SSE side-channel parser to receive a terminal usage chunk; without
/// it, OpenAI omits the chunk and post-stream audit accounting degrades to
/// `None` (same shape as a buffered request with no usage).
///
/// Returns the original body bytes unchanged when:
///   - `stream` is missing or `false` (no injection needed; buffered branch
///     handles usage parsing from the JSON response body),
///   - the request already specifies `stream_options.include_usage` (caller
///     opt-out is honored — we never overwrite an explicit value).
///
/// Errors only when the body is malformed JSON. Callers that prefer to
/// degrade silently can `.unwrap_or_else(|_| body.to_vec())`.
pub fn inject_openai_include_usage(body: &[u8]) -> Result<Vec<u8>, BodyError> {
    let mut v: serde_json::Value = serde_json::from_slice(body)?;
    let streaming = v.get("stream").and_then(|s| s.as_bool()).unwrap_or(false);
    if !streaming {
        return Ok(body.to_vec());
    }
    if let Some(obj) = v.as_object_mut() {
        let opts = obj
            .entry("stream_options".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if let Some(opts) = opts.as_object_mut() {
            opts.entry("include_usage".to_string())
                .or_insert(serde_json::Value::Bool(true));
        }
    }
    Ok(serde_json::to_vec(&v)?)
}

/// Walk an OpenAI chat-completions / completions / responses request body and
/// concatenate the user-visible text contents for tokenization. Returns the
/// empty string on any structural surprise (caller's bytes/4 fallback covers).
pub fn extract_openai_text(body: &[u8]) -> String {
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    let mut out = String::new();
    if let Some(arr) = v.get("messages").and_then(|m| m.as_array()) {
        for msg in arr {
            match msg.get("content") {
                Some(serde_json::Value::String(s)) => {
                    out.push_str(s);
                    out.push('\n');
                }
                Some(serde_json::Value::Array(blocks)) => {
                    for blk in blocks {
                        if blk.get("type").and_then(|t| t.as_str()) == Some("text") {
                            if let Some(t) = blk.get("text").and_then(|t| t.as_str()) {
                                out.push_str(t);
                                out.push('\n');
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    } else if let Some(p) = v.get("prompt").and_then(|p| p.as_str()) {
        out.push_str(p);
    } else if let Some(p) = v.get("input").and_then(|p| p.as_str()) {
        out.push_str(p);
    }
    out
}
