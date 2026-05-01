use std::collections::HashSet;
use subtle::ConstantTimeEq;

#[derive(Clone, Default)]
pub struct BearerStore {
    tokens: HashSet<String>,
}

impl BearerStore {
    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }
}

impl FromIterator<String> for BearerStore {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> Self {
        Self { tokens: iter.into_iter().collect() }
    }
}

pub fn verify_bearer(store: &BearerStore, header: Option<&str>) -> bool {
    let Some(h) = header else { return false };
    let Some(presented) = h.strip_prefix("Bearer ") else { return false };
    if presented.is_empty() {
        return false;
    }
    let presented_bytes = presented.as_bytes();
    // Walk every stored token to keep timing constant w.r.t. how many tokens
    // are configured — short-circuiting on the first match would leak position.
    let mut accepted = false;
    for known in &store.tokens {
        let known_bytes = known.as_bytes();
        if known_bytes.len() == presented_bytes.len() && known_bytes.ct_eq(presented_bytes).into() {
            accepted = true;
        }
    }
    accepted
}
