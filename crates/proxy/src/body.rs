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
}

#[derive(Deserialize)]
struct AnthropicReqShape {
    model: Option<String>,
}

#[derive(Deserialize)]
struct OpenAIReqShape {
    model: Option<String>,
}

fn estimate_input_tokens(byte_len: usize) -> i64 {
    // Rough rule of thumb: ~4 bytes/token across English text + JSON overhead.
    // Pre-flight only — reconciled post-flight against upstream's `usage`.
    let n = byte_len.div_ceil(4);
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub fn extract_model_from_anthropic(body: &[u8]) -> Result<RequestPreview, BodyError> {
    let parsed: AnthropicReqShape = serde_json::from_slice(body)?;
    let model = parsed.model.ok_or(BodyError::MissingModel)?;
    Ok(RequestPreview {
        model,
        byte_len: body.len(),
        estimated_input_tokens: estimate_input_tokens(body.len()),
    })
}

pub fn extract_model_from_openai(body: &[u8]) -> Result<RequestPreview, BodyError> {
    let parsed: OpenAIReqShape = serde_json::from_slice(body)?;
    let model = parsed.model.ok_or(BodyError::MissingModel)?;
    Ok(RequestPreview {
        model,
        byte_len: body.len(),
        estimated_input_tokens: estimate_input_tokens(body.len()),
    })
}
