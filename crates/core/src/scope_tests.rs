use super::scope::*;
use std::collections::HashMap;

#[test]
fn scope_matches_exact_agent() {
    let pred = ScopePredicate {
        agent_id: Some("pr-review".into()),
        provider: None,
        model_glob: None,
        tags: HashMap::new(),
    };
    let scope = ScopeAxes {
        agent_id: "pr-review".into(),
        provider: "anthropic".into(),
        model: "claude-opus".into(),
        tags: HashMap::new(),
    };
    assert!(pred.matches(&scope));
}

#[test]
fn scope_wildcard_tag_matches_any_value() {
    let mut pred_tags = HashMap::new();
    pred_tags.insert("customer_id".into(), "*".into());
    let pred = ScopePredicate { agent_id: None, provider: None, model_glob: None, tags: pred_tags };

    let mut tags = HashMap::new();
    tags.insert("customer_id".into(), "acme-corp".into());
    let scope = ScopeAxes { agent_id: "any".into(), provider: "openai".into(), model: "gpt-4".into(), tags };
    assert!(pred.matches(&scope));
}

#[test]
fn model_glob_matches_prefix() {
    let pred = ScopePredicate {
        agent_id: None,
        provider: None,
        model_glob: Some("gpt-4*".into()),
        tags: HashMap::new(),
    };
    let scope = |m: &str| ScopeAxes {
        agent_id: "a".into(),
        provider: "openai".into(),
        model: m.into(),
        tags: HashMap::new(),
    };
    assert!(pred.matches(&scope("gpt-4")));
    assert!(pred.matches(&scope("gpt-4-turbo")));
    assert!(!pred.matches(&scope("gpt-3.5")));
}

#[test]
fn scope_does_not_match_wrong_agent_id() {
    let pred = ScopePredicate {
        agent_id: Some("pr-review".into()),
        provider: None,
        model_glob: None,
        tags: HashMap::new(),
    };
    let scope = ScopeAxes {
        agent_id: "data-extractor".into(),
        provider: "anthropic".into(),
        model: "claude-opus".into(),
        tags: HashMap::new(),
    };
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_wildcard_tag_does_not_match_missing_key() {
    // Wildcard ("*") on a tag still requires the key to be present.
    let mut pred_tags = HashMap::new();
    pred_tags.insert("customer_id".into(), "*".into());
    let pred = ScopePredicate { agent_id: None, provider: None, model_glob: None, tags: pred_tags };
    let scope = ScopeAxes {
        agent_id: "a".into(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
    };
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_does_not_match_wrong_tag_value() {
    let mut pred_tags = HashMap::new();
    pred_tags.insert("customer_id".into(), "acme-corp".into());
    let pred = ScopePredicate { agent_id: None, provider: None, model_glob: None, tags: pred_tags };
    let mut tags = HashMap::new();
    tags.insert("customer_id".into(), "globex-inc".into());
    let scope = ScopeAxes { agent_id: "a".into(), provider: "openai".into(), model: "gpt-4".into(), tags };
    assert!(!pred.matches(&scope));
}
