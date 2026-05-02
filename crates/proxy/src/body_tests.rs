#![allow(non_snake_case)]
use super::body::{
    extract_model_from_anthropic, extract_model_from_openai, extract_openai_text,
    inject_openai_include_usage,
};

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

#[test]
fn extract_openai_text__concatenates_string_content_per_message() {
    let body = br#"{"model":"gpt-4o","messages":[{"role":"system","content":"you are helpful"},{"role":"user","content":"hi"}]}"#;
    let txt = extract_openai_text(body);
    assert!(txt.contains("you are helpful"));
    assert!(txt.contains("hi"));
}

#[test]
fn extract_openai_text__walks_multimodal_text_blocks_only() {
    // Text blocks contribute; non-text blocks (e.g. image_url) are ignored.
    let body = br#"{"model":"gpt-4o","messages":[{"role":"user","content":[{"type":"text","text":"describe this"},{"type":"image_url","image_url":{"url":"https://example.com/x.png"}}]}]}"#;
    let txt = extract_openai_text(body);
    assert!(txt.contains("describe this"));
    assert!(!txt.contains("example.com"));
}

#[test]
fn extract_openai_text__falls_back_to_prompt_field_for_completions_api() {
    let body = br#"{"model":"gpt-3.5-turbo-instruct","prompt":"once upon a time"}"#;
    let txt = extract_openai_text(body);
    assert!(txt.contains("once upon a time"));
}

#[test]
fn extract_openai_text__falls_back_to_input_field_for_responses_api() {
    let body = br#"{"model":"gpt-4o","input":"hello world"}"#;
    let txt = extract_openai_text(body);
    assert!(txt.contains("hello world"));
}

#[test]
fn extract_openai_text__returns_empty_on_malformed_json() {
    // Caller's bytes/4 fallback covers this — the function must not panic.
    let body = br#"{not json"#;
    assert_eq!(extract_openai_text(body), "");
}

#[test]
fn extract_openai_text__returns_empty_when_no_recognized_field() {
    // Valid JSON but no messages/prompt/input — returns empty string.
    let body = br#"{"model":"gpt-4o","tools":[]}"#;
    assert_eq!(extract_openai_text(body), "");
}

#[test]
fn inject_openai_include_usage__adds_when_streaming_and_missing() {
    let input = br#"{"model":"gpt-4o","stream":true,"messages":[]}"#;
    let out = inject_openai_include_usage(input).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["stream_options"]["include_usage"], serde_json::Value::Bool(true));
}

#[test]
fn inject_openai_include_usage__leaves_existing_value_alone() {
    let input = br#"{"model":"gpt-4o","stream":true,"stream_options":{"include_usage":false}}"#;
    let out = inject_openai_include_usage(input).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["stream_options"]["include_usage"], serde_json::Value::Bool(false));
}

#[test]
fn inject_openai_include_usage__noop_when_not_streaming() {
    let input = br#"{"model":"gpt-4o","stream":false,"messages":[]}"#;
    let out = inject_openai_include_usage(input).unwrap();
    assert_eq!(out, input);
}
