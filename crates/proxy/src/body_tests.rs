use super::body::{extract_model_from_anthropic, extract_model_from_openai};

#[test]
fn anthropic_messages_body_yields_model() {
    let body = br#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let p = extract_model_from_anthropic(body).unwrap();
    assert_eq!(p.model, "claude-3-5-sonnet-20241022");
    assert!(p.byte_len > 0);
}

#[test]
fn openai_chat_completions_body_yields_model() {
    let body = br#"{"model":"gpt-4o","messages":[{"role":"user","content":"hi"}]}"#;
    let p = extract_model_from_openai(body).unwrap();
    assert_eq!(p.model, "gpt-4o");
}

#[test]
fn missing_model_returns_err() {
    let body = br#"{"messages":[{"role":"user","content":"hi"}]}"#;
    assert!(extract_model_from_anthropic(body).is_err());
    assert!(extract_model_from_openai(body).is_err());
}

#[test]
fn malformed_json_returns_err() {
    let body = br#"{not json"#;
    assert!(extract_model_from_anthropic(body).is_err());
}

#[test]
fn request_preview_estimates_input_tokens_from_byte_len() {
    let body = br#"{"model":"x","messages":[{"role":"user","content":"hello"}]}"#;
    let p = extract_model_from_openai(body).unwrap();
    // Simple heuristic: ceil(bytes / 4). Body is ~60 bytes → ~15 tokens.
    assert!(p.estimated_input_tokens >= 10 && p.estimated_input_tokens <= 25);
}
