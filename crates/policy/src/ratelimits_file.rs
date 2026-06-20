use serde::{Deserialize, Serialize};
use spendwall_core::ScopePredicate;
use std::path::Path;
use thiserror::Error;

/// One rate-limit rule. Limits request COUNT and/or TOKEN count over a short
/// sliding window, independent of the spend-caps engine. At least one of
/// `max_requests` / `max_tokens` must be set — a rule that limits neither is
/// meaningless and rejected at load time.
///
/// `scope` is a [`ScopePredicate`] reused verbatim from the caps engine: a
/// rule binds only to requests whose [`spendwall_core::ScopeAxes`] satisfy
/// every non-`None` axis (agent_id / provider / model_glob / app / key_id /
/// tags). `#[serde(default)]` lets operators omit `[ratelimit.scope]` for a
/// global rule that matches every request.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RateLimit {
    pub id: String,
    #[serde(default)]
    pub scope: ScopePredicate,
    /// Length of the sliding window in seconds. Must be > 0.
    pub window_secs: u64,
    /// Max requests permitted within the window. `None` = no request-count
    /// limit (token limit only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_requests: Option<u64>,
    /// Max tokens (input + estimated output) permitted within the window.
    /// `None` = no token limit (request-count limit only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

/// On-disk shape of `ratelimits.toml`: a single `[[ratelimit]]` array-of-tables.
/// Mirrors [`crate::caps_file::CapsFile`] — same load/validate/missing-file
/// semantics so operators get one mental model for both config files.
///
/// Empty file (or missing file) yields an empty `ratelimits` vector and is not
/// an error: a freshly-init'd Spendwall starts with no rate limits.
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct RateLimitsFile {
    #[serde(default, rename = "ratelimit")]
    pub ratelimits: Vec<RateLimit>,
}

#[derive(Debug, Error)]
pub enum RateLimitsFileError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("duplicate ratelimit id: {0}")]
    DuplicateId(String),
    #[error("ratelimit '{0}': window_secs must be > 0")]
    ZeroWindow(String),
    #[error("ratelimit '{0}': at least one of max_requests / max_tokens is required")]
    NoLimit(String),
}

impl RateLimitsFile {
    /// Read and parse `ratelimits.toml`. Missing file is treated as an empty
    /// document — mirrors [`crate::caps_file::CapsFile::load_from_path`]: no
    /// rate limits is a valid (and default) state. A file that exists but
    /// fails to parse or validate is an error: silent recovery would let an
    /// operator believe a typo'd rule was enforced when it wasn't.
    pub fn load_from_path(path: &Path) -> Result<Self, RateLimitsFileError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let s = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&s)?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Reject duplicate ids (limiter state is keyed on the rule id, so a
    /// collision would silently merge two rules' windows), zero-length
    /// windows, and rules that limit neither requests nor tokens.
    pub fn validate(&self) -> Result<(), RateLimitsFileError> {
        let mut seen = std::collections::HashSet::new();
        for rl in &self.ratelimits {
            if !seen.insert(rl.id.as_str()) {
                return Err(RateLimitsFileError::DuplicateId(rl.id.clone()));
            }
            if rl.window_secs == 0 {
                return Err(RateLimitsFileError::ZeroWindow(rl.id.clone()));
            }
            if rl.max_requests.is_none() && rl.max_tokens.is_none() {
                return Err(RateLimitsFileError::NoLimit(rl.id.clone()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "ratelimits_file_tests.rs"]
mod ratelimits_file_tests;
