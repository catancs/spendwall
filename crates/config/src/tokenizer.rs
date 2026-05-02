use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use tiktoken_rs::CoreBPE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderTokenizer {
    OpenAI,
}

#[derive(Debug, thiserror::Error)]
pub enum TokenizerError {
    #[error("tiktoken-rs failed to load encoder: {0}")]
    Load(String),
    #[error("encoder not available for provider {0:?}")]
    Unsupported(ProviderTokenizer),
}

#[derive(Clone, Default)]
pub struct TokenizerHandle {
    inner: Arc<RwLock<TokenizerInner>>,
}

#[derive(Default)]
struct TokenizerInner {
    openai_cache: HashMap<&'static str, Arc<CoreBPE>>,
}

impl TokenizerHandle {
    pub fn new_for_test() -> Self {
        Self::default()
    }

    pub fn count_tokens(
        &self,
        provider: ProviderTokenizer,
        model: &str,
        text: &str,
    ) -> Result<usize, TokenizerError> {
        match provider {
            ProviderTokenizer::OpenAI => {
                let encoder = self.openai_encoder_for(model)?;
                Ok(encoder.encode_with_special_tokens(text).len())
            }
        }
    }

    pub fn cache_size(&self) -> usize {
        self.inner.read().openai_cache.len()
    }

    fn openai_encoder_for(&self, model: &str) -> Result<Arc<CoreBPE>, TokenizerError> {
        let key = openai_encoding_key(model);
        if let Some(e) = self.inner.read().openai_cache.get(key) {
            return Ok(e.clone());
        }
        let bpe = match key {
            "o200k_base" => tiktoken_rs::o200k_base(),
            "cl100k_base" => tiktoken_rs::cl100k_base(),
            _ => tiktoken_rs::o200k_base(),
        }
        .map_err(|e| TokenizerError::Load(e.to_string()))?;
        let arc = Arc::new(bpe);
        self.inner.write().openai_cache.insert(key, arc.clone());
        Ok(arc)
    }
}

fn openai_encoding_key(model: &str) -> &'static str {
    if model.starts_with("gpt-4o") || model.starts_with("o1") || model.starts_with("o3") {
        "o200k_base"
    } else if model.starts_with("gpt-4") || model.starts_with("gpt-3.5") {
        "cl100k_base"
    } else {
        "o200k_base"
    }
}
