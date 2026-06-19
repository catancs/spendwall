use super::{KeyStore, KeyStoreError};
use chrono::{Duration, Utc};

fn hdr(token: &str) -> String {
    format!("Bearer {token}")
}

#[test]
fn legacy_bearer_tokens_load_as_anonymous_keys() {
    let store = KeyStore::from_toml_str("[bearer]\ntokens = [\"swk_a\", \"swk_b\"]\n").unwrap();
    let now = Utc::now();
    let a = store.resolve_key(Some(&hdr("swk_a")), now).expect("swk_a resolves");
    assert!(a.scope == spendwall_core::ScopePredicate::default(), "legacy key is unscoped");
    assert!(a.budget.is_none());
    assert!(a.expires_at.is_none());
    assert!(store.resolve_key(Some(&hdr("swk_b")), now).is_some());
}

#[test]
fn rich_key_table_parses_id_scope_budget_expiry() {
    let toml = r#"
[[key]]
id = "ci"
token = "swk_ci"
expires_at = "2999-01-01T00:00:00Z"
[key.scope]
provider = "anthropic"
model_glob = "claude-*"
[key.budget]
period = "30d"
limit_cents = 10000
action = "block"
"#;
    let store = KeyStore::from_toml_str(toml).unwrap();
    let now = Utc::now();
    let k = store.resolve_key(Some(&hdr("swk_ci")), now).expect("swk_ci resolves");
    assert_eq!(k.id, "ci");
    assert_eq!(k.scope.provider.as_deref(), Some("anthropic"));
    assert_eq!(k.scope.model_glob.as_deref(), Some("claude-*"));
    let b = k.budget.as_ref().expect("has budget");
    assert_eq!(b.period, "30d");
    assert_eq!(b.limit_cents, 10000);
    assert_eq!(b.action, "block");
}

#[test]
fn legacy_and_rich_keys_coexist() {
    let toml = "[bearer]\ntokens = [\"swk_legacy\"]\n\n[[key]]\nid = \"ci\"\ntoken = \"swk_ci\"\n";
    let store = KeyStore::from_toml_str(toml).unwrap();
    let now = Utc::now();
    assert!(store.resolve_key(Some(&hdr("swk_legacy")), now).is_some());
    assert_eq!(store.resolve_key(Some(&hdr("swk_ci")), now).unwrap().id, "ci");
}

#[test]
fn resolve_rejects_unknown_missing_prefix_and_empty() {
    let store = KeyStore::from_toml_str("[bearer]\ntokens = [\"swk_a\"]\n").unwrap();
    let now = Utc::now();
    assert!(store.resolve_key(Some(&hdr("swk_zzz")), now).is_none());
    assert!(store.resolve_key(Some("swk_a"), now).is_none(), "missing Bearer prefix");
    assert!(store.resolve_key(Some("Bearer "), now).is_none(), "empty token");
    assert!(store.resolve_key(None, now).is_none());
}

#[test]
fn expired_key_does_not_resolve() {
    let toml = "[[key]]\nid = \"k\"\ntoken = \"swk_k\"\nexpires_at = \"2000-01-01T00:00:00Z\"\n";
    let store = KeyStore::from_toml_str(toml).unwrap();
    // matches by token but is past expiry → None.
    assert!(store.resolve_key(Some(&hdr("swk_k")), Utc::now()).is_none());
    // before its expiry it would resolve (sanity via an early `now`).
    let before = chrono::DateTime::parse_from_rfc3339("1999-01-01T00:00:00Z").unwrap().with_timezone(&Utc);
    assert!(store.resolve_key(Some(&hdr("swk_k")), before).is_some());
}

#[test]
fn revoked_key_does_not_resolve() {
    let now = Utc::now();
    let revoked = (now - Duration::hours(1)).to_rfc3339();
    let toml = format!("[[key]]\nid = \"k\"\ntoken = \"swk_k\"\nrevoked_at = \"{revoked}\"\n");
    let store = KeyStore::from_toml_str(&toml).unwrap();
    assert!(store.resolve_key(Some(&hdr("swk_k")), now).is_none());
}

#[test]
fn duplicate_ids_are_rejected() {
    let toml = "[[key]]\nid = \"dup\"\ntoken = \"swk_1\"\n\n[[key]]\nid = \"dup\"\ntoken = \"swk_2\"\n";
    assert!(matches!(KeyStore::from_toml_str(toml), Err(KeyStoreError::DuplicateId(_))));
}

#[test]
fn missing_file_loads_empty_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = KeyStore::load_from_path(&dir.path().join("nope.toml")).unwrap();
    assert!(store.resolve_key(Some(&hdr("swk_a")), Utc::now()).is_none());
}
