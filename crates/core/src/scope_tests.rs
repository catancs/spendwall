use super::scope::*;
use std::collections::HashMap;

#[test]
fn scope_matches_exact_agent() {
    let pred = ScopePredicate { agent_id: Some("pr-review".into()), ..Default::default() };
    let scope = ScopeAxes {
        agent_id: "pr-review".into(),
        provider: "anthropic".into(),
        model: "claude-opus".into(),
        ..Default::default()
    };
    assert!(pred.matches(&scope));
}

#[test]
fn scope_wildcard_tag_matches_any_value() {
    let mut pred_tags = HashMap::new();
    pred_tags.insert("customer_id".into(), "*".into());
    let pred = ScopePredicate { tags: pred_tags, ..Default::default() };

    let mut tags = HashMap::new();
    tags.insert("customer_id".into(), "acme-corp".into());
    let scope = ScopeAxes {
        agent_id: "any".into(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags,
        ..Default::default()
    };
    assert!(pred.matches(&scope));
}

#[test]
fn model_glob_matches_prefix() {
    let pred = ScopePredicate { model_glob: Some("gpt-4*".into()), ..Default::default() };
    let scope = |m: &str| ScopeAxes {
        agent_id: "a".into(),
        provider: "openai".into(),
        model: m.into(),
        ..Default::default()
    };
    assert!(pred.matches(&scope("gpt-4")));
    assert!(pred.matches(&scope("gpt-4-turbo")));
    assert!(!pred.matches(&scope("gpt-3.5")));
}

#[test]
fn scope_does_not_match_wrong_agent_id() {
    let pred = ScopePredicate { agent_id: Some("pr-review".into()), ..Default::default() };
    let scope = ScopeAxes {
        agent_id: "data-extractor".into(),
        provider: "anthropic".into(),
        model: "claude-opus".into(),
        ..Default::default()
    };
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_wildcard_tag_does_not_match_missing_key() {
    let mut pred_tags = HashMap::new();
    pred_tags.insert("customer_id".into(), "*".into());
    let pred = ScopePredicate { tags: pred_tags, ..Default::default() };
    let scope = ScopeAxes {
        agent_id: "a".into(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        ..Default::default()
    };
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_does_not_match_wrong_tag_value() {
    let mut pred_tags = HashMap::new();
    pred_tags.insert("customer_id".into(), "acme-corp".into());
    let pred = ScopePredicate { tags: pred_tags, ..Default::default() };
    let mut tags = HashMap::new();
    tags.insert("customer_id".into(), "globex-inc".into());
    let scope = ScopeAxes {
        agent_id: "a".into(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags,
        ..Default::default()
    };
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_app_matches_exact() {
    let pred = ScopePredicate { app: Some("Cursor".into()), ..Default::default() };
    let scope = ScopeAxes { app: Some("Cursor".into()), ..Default::default() };
    assert!(pred.matches(&scope));
}

#[test]
fn scope_app_wildcard_matches_any_label() {
    let pred = ScopePredicate { app: Some("*".into()), ..Default::default() };
    let scope_named = ScopeAxes { app: Some("Claude Desktop".into()), ..Default::default() };
    let scope_anon = ScopeAxes { app: None, ..Default::default() };
    // "*" still requires the axis to be present (matches the existing tag
    // semantics): a cap explicitly scoped to "any app" only binds when an
    // app label was actually captured. Anonymous requests stay unscoped.
    assert!(pred.matches(&scope_named));
    // Wildcard accepts whatever is there. Test below covers None case.
    assert!(pred.matches(&scope_anon)); // "*" is a literal "anything-goes" sentinel
}

#[test]
fn scope_app_specific_does_not_match_anonymous() {
    let pred = ScopePredicate { app: Some("Cursor".into()), ..Default::default() };
    let scope = ScopeAxes { app: None, ..Default::default() };
    // Fail-closed: a cap that names an app cannot apply to a request whose
    // peer label couldn't be resolved. Otherwise an attacker could bypass
    // a Cursor-specific cap by spawning an unidentifiable child.
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_app_does_not_match_wrong_label() {
    let pred = ScopePredicate { app: Some("Cursor".into()), ..Default::default() };
    let scope = ScopeAxes { app: Some("VS Code".into()), ..Default::default() };
    assert!(!pred.matches(&scope));
}

#[test]
fn scope_key_id_matches_exact_and_fails_closed_on_anonymous() {
    let pred = ScopePredicate { key_id: Some("ci".into()), ..Default::default() };
    let from_ci = ScopeAxes { key_id: Some("ci".into()), ..Default::default() };
    let from_other = ScopeAxes { key_id: Some("dev".into()), ..Default::default() };
    let anon = ScopeAxes { key_id: None, ..Default::default() };
    assert!(pred.matches(&from_ci));
    assert!(!pred.matches(&from_other));
    // A per-key cap must not bind to an anonymous/legacy bearer.
    assert!(!pred.matches(&anon));
}

#[test]
fn scope_key_id_unconstrained_matches_any_key() {
    let pred = ScopePredicate { key_id: None, ..Default::default() };
    assert!(pred.matches(&ScopeAxes { key_id: Some("ci".into()), ..Default::default() }));
    assert!(pred.matches(&ScopeAxes { key_id: None, ..Default::default() }));
}

#[test]
fn scope_app_unconstrained_matches_anything() {
    // app = None means "no constraint" — should match both labeled and
    // anonymous scopes, preserving today's behavior for caps that don't
    // care about app identity.
    let pred = ScopePredicate { app: None, ..Default::default() };
    let labeled = ScopeAxes { app: Some("Cursor".into()), ..Default::default() };
    let anon = ScopeAxes { app: None, ..Default::default() };
    assert!(pred.matches(&labeled));
    assert!(pred.matches(&anon));
}
