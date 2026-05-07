use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A predicate over scope axes used by policy evaluation.
///
/// Each axis (`agent_id`, `provider`, `model_glob`, `tags`) is independent.
/// `None` means "no constraint on this axis"; `Some("*")` means "this axis
/// must match anything" (semantically equivalent to `None`, but distinct in
/// `PartialEq` — callers needing canonical equality should normalize
/// `Some("*")` to `None` themselves). For tags, the wildcard token is the
/// literal string `"*"` as the value: a `tags` entry constrains the key to
/// be present; the value `"*"` accepts any value, otherwise it must match
/// exactly.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScopePredicate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_glob: Option<String>,
    /// Match against the human label resolved from the calling process's
    /// executable path (see `peer::resolve_label`). `Some("*")` and `None`
    /// both mean "any". Caps with an `app` constraint apply *in addition*
    /// to other constraints (conjunction): a request must satisfy every
    /// non-`None` axis for the cap to bind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub tags: HashMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub struct ScopeAxes {
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    /// The peer-derived app label for this request, if known. `None` when
    /// peer-cred capture failed or the executable matched no curated entry
    /// and no override.
    pub app: Option<String>,
    pub tags: HashMap<String, String>,
}

impl ScopePredicate {
    pub fn matches(&self, scope: &ScopeAxes) -> bool {
        if let Some(a) = &self.agent_id {
            if a != "*" && a != &scope.agent_id {
                return false;
            }
        }
        if let Some(p) = &self.provider {
            if p != "*" && p != &scope.provider {
                return false;
            }
        }
        if let Some(g) = &self.model_glob {
            if !glob_match(g, &scope.model) {
                return false;
            }
        }
        if let Some(want) = &self.app {
            if want != "*" {
                match &scope.app {
                    // No app captured (peer-cred failed or no label match).
                    // A cap that names a specific app cannot bind to an
                    // anonymous request — fail closed on this axis.
                    None => return false,
                    Some(actual) if want != actual => return false,
                    _ => {}
                }
            }
        }
        for (k, want) in &self.tags {
            match scope.tags.get(k) {
                None => return false,
                Some(actual) if want == "*" || want == actual => {}
                _ => return false,
            }
        }
        true
    }
}

fn glob_match(pattern: &str, candidate: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return candidate.starts_with(prefix);
    }
    pattern == candidate
}
