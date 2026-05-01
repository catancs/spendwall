use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TagPattern {
    Wildcard,
    Exact(String),
}

impl<S: Into<String>> From<S> for TagPattern {
    fn from(s: S) -> Self { TagPattern::Exact(s.into()) }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScopePredicate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_glob: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub tags: HashMap<String, TagPattern>,
}

#[derive(Debug, Clone)]
pub struct ScopeAxes {
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    pub tags: HashMap<String, String>,
}

impl ScopePredicate {
    pub fn matches(&self, scope: &ScopeAxes) -> bool {
        if let Some(a) = &self.agent_id {
            if a != "*" && a != &scope.agent_id { return false; }
        }
        if let Some(p) = &self.provider {
            if p != "*" && p != &scope.provider { return false; }
        }
        if let Some(g) = &self.model_glob {
            if !glob_match(g, &scope.model) { return false; }
        }
        for (k, want) in &self.tags {
            match (want, scope.tags.get(k)) {
                (TagPattern::Wildcard, Some(_)) => {}
                (TagPattern::Wildcard, None)    => return false,
                (TagPattern::Exact(v), Some(actual)) if v == actual => {}
                _ => return false,
            }
        }
        true
    }
}

fn glob_match(pattern: &str, candidate: &str) -> bool {
    if pattern == "*" { return true; }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return candidate.starts_with(prefix);
    }
    pattern == candidate
}
