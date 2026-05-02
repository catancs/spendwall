#![allow(non_snake_case)]
use super::tokenizer::{ProviderTokenizer, TokenizerHandle};

#[test]
fn tokenizer_handle__openai_gpt4o_returns_known_count_for_short_string() {
    let h = TokenizerHandle::new_for_test();
    let n = h.count_tokens(ProviderTokenizer::OpenAI, "gpt-4o", "hello world").unwrap();
    // tiktoken-rs(o200k_base): "hello world" → 2 tokens.
    assert_eq!(n, 2);
}

#[test]
fn tokenizer_handle__openai_unknown_model_falls_back_to_o200k_base() {
    let h = TokenizerHandle::new_for_test();
    let n = h.count_tokens(ProviderTokenizer::OpenAI, "gpt-future-9000", "the quick brown fox").unwrap();
    assert!(n >= 4);
}

#[test]
fn tokenizer_handle__caches_encoder_between_calls() {
    let h = TokenizerHandle::new_for_test();
    let _ = h.count_tokens(ProviderTokenizer::OpenAI, "gpt-4o", "first").unwrap();
    let _ = h.count_tokens(ProviderTokenizer::OpenAI, "gpt-4o", "second").unwrap();
    assert_eq!(h.cache_size(), 1); // single encoder for o200k_base.
}
