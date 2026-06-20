use super::*;
use crate::keys::{KeyBudget, KeyStore};
use chrono::Utc;
use spendwall_core::ScopePredicate;
use tempfile::tempdir;

fn named_key(id: &str, token: &str) -> KeyRecord {
    KeyRecord {
        id: id.into(),
        token: token.into(),
        scope: ScopePredicate::default(),
        budget: None,
        created_at: None,
        expires_at: None,
        revoked_at: None,
        team_id: None,
        anonymous: false,
    }
}

#[test]
fn upsert_creates_and_reloads() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    upsert_key(&path, &named_key("ci", "swk_ci")).unwrap();
    let store = KeyStore::load_from_path(&path).unwrap();
    let rec = store.resolve_key(Some("Bearer swk_ci"), Utc::now()).expect("resolves");
    assert_eq!(rec.id, "ci");
}

#[test]
fn upsert_replaces_same_id_no_dup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    upsert_key(&path, &named_key("ci", "swk_old")).unwrap();
    upsert_key(&path, &named_key("ci", "swk_new")).unwrap();
    let store = KeyStore::load_from_path(&path).unwrap();
    assert!(store.resolve_key(Some("Bearer swk_new"), Utc::now()).is_some());
    assert!(store.resolve_key(Some("Bearer swk_old"), Utc::now()).is_none(), "old token replaced");
    assert_eq!(store.records().filter(|r| r.id == "ci").count(), 1, "exactly one record");
}

#[test]
fn upsert_preserves_legacy_bearer() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    std::fs::write(&path, "[bearer]\ntokens = [\"swk_legacy\"]\n").unwrap();
    upsert_key(&path, &named_key("ci", "swk_ci")).unwrap();
    let store = KeyStore::load_from_path(&path).unwrap();
    assert!(store.resolve_key(Some("Bearer swk_legacy"), Utc::now()).is_some(), "legacy bearer kept");
    assert!(store.resolve_key(Some("Bearer swk_ci"), Utc::now()).is_some());
}

#[test]
fn upsert_with_timestamps_scope_and_budget_roundtrips() {
    // Probes the toml "values before tables" serialization ordering: a record
    // with both timestamp values AND nested scope/budget tables must serialize.
    let dir = tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    let mut k = named_key("ci", "swk_ci");
    k.created_at = Some(Utc::now());
    k.expires_at = Some(Utc::now());
    k.scope = ScopePredicate { provider: Some("openai".into()), ..Default::default() };
    k.budget = Some(KeyBudget { period: "30d".into(), limit_cents: 10_000, action: "block".into() });
    upsert_key(&path, &k).unwrap();
    let store = KeyStore::load_from_path(&path).unwrap();
    let rec = store.records().find(|r| r.id == "ci").expect("present");
    assert!(rec.created_at.is_some());
    assert_eq!(rec.scope.provider.as_deref(), Some("openai"));
    let b = rec.budget.as_ref().expect("budget");
    assert_eq!((b.period.as_str(), b.limit_cents, b.action.as_str()), ("30d", 10_000, "block"));
}

#[test]
fn revoke_sets_revoked_at_and_blocks_resolution() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    upsert_key(&path, &named_key("ci", "swk_ci")).unwrap();
    revoke_key(&path, "ci", Utc::now()).unwrap();
    let store = KeyStore::load_from_path(&path).unwrap();
    assert!(store.resolve_key(Some("Bearer swk_ci"), Utc::now()).is_none(), "revoked key rejected");
    let rec = store.records().find(|r| r.id == "ci").expect("record retained (soft delete)");
    assert!(rec.revoked_at.is_some());
}

#[test]
fn revoke_unknown_id_is_not_found() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("auth.toml");
    upsert_key(&path, &named_key("ci", "swk_ci")).unwrap();
    assert!(matches!(revoke_key(&path, "nope", Utc::now()), Err(KeyWriteError::NotFound(_))));
}
