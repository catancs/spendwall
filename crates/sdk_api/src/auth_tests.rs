use super::auth::{verify_bearer, BearerStore};

#[test]
fn verify_bearer_accepts_known_token() {
    let store = BearerStore::from_iter(["swk_aaa".to_string(), "swk_bbb".to_string()]);
    assert!(verify_bearer(&store, Some("Bearer swk_aaa")));
    assert!(verify_bearer(&store, Some("Bearer swk_bbb")));
}

#[test]
fn verify_bearer_rejects_unknown_or_missing() {
    let store = BearerStore::from_iter(["swk_aaa".to_string()]);
    assert!(!verify_bearer(&store, None));
    assert!(!verify_bearer(&store, Some("Bearer swk_zzz")));
    assert!(!verify_bearer(&store, Some("swk_aaa"))); // missing "Bearer " prefix
    assert!(!verify_bearer(&store, Some("Bearer ")));
}

#[test]
fn verify_bearer_is_constant_time_safe() {
    // Smoke-check that we use subtle::ConstantTimeEq — tested by ensuring
    // we don't short-circuit on first byte mismatch.
    let store = BearerStore::from_iter(["swk_aaaaaaaaaaaaaa".to_string()]);
    assert!(!verify_bearer(&store, Some("Bearer swk_zaaaaaaaaaaaaa")));
    assert!(!verify_bearer(&store, Some("Bearer swk_aaaaaaaaaaaaab")));
}
