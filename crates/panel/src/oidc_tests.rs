//! Tests for SSO via OIDC (Tier 2 Phase 2B). No live network: ID tokens are
//! minted + verified offline with a test RSA key, and provisioning runs against
//! a temp SQLite DB. Covers the mandated cases (design §11):
//!   * ID-token validation accepts a good token and REJECTS expired /
//!     wrong-aud / bad-signature / bad-nonce.
//!   * JIT provisioning creates a passwordless external user with the mapped
//!     role; re-login reconciles the role from current claims.
//!   * group→role mapping correctness (incl. highest-role-wins + no-group).

use crate::oidc::{
    map_groups_to_role, map_groups_to_team_names, provision_oidc_user, validate_id_token,
    GroupsClaims,
};
use chrono::{Duration, Utc};
use openidconnect::core::{
    CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
    CoreRsaPrivateSigningKey,
};
use openidconnect::{
    AccessToken, Audience, EndUserEmail, IdToken, IdTokenClaims, IdTokenVerifier, IssuerUrl,
    JsonWebKeyId, Nonce, PrivateSigningKey, StandardClaims, SubjectIdentifier,
};
use spendwall_auth::{Role, UserStore};
use spendwall_config::OidcCfg;

/// The `groups`-aware ID token type the validator consumes (matches the alias
/// in `oidc.rs`).
type GroupsIdToken =
    IdToken<GroupsClaims, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;

const TEST_RSA_PEM: &str = include_str!("test_fixtures_oidc_rsa.pem");
const ISSUER: &str = "https://idp.example.com";
const CLIENT_ID: &str = "spendwall-client";

fn signing_key() -> CoreRsaPrivateSigningKey {
    CoreRsaPrivateSigningKey::from_pem(TEST_RSA_PEM, Some(JsonWebKeyId::new("test-key-1".into())))
        .expect("valid test RSA key")
}

/// A verifier built from the test key's public JWKS — exactly what production
/// gets from discovery, but offline.
fn verifier() -> IdTokenVerifier<'static, openidconnect::core::CoreJsonWebKey> {
    let jwks = CoreJsonWebKeySet::new(vec![signing_key().as_verification_key()]);
    IdTokenVerifier::new_public_client(
        openidconnect::ClientId::new(CLIENT_ID.into()),
        IssuerUrl::new(ISSUER.into()).unwrap(),
        jwks,
    )
}

/// Mint a signed ID token. `nonce`, `audience`, `issuer`, expiry, signing-key,
/// and the `groups` claim are all parameterized so each negative test perturbs
/// exactly one input.
#[allow(clippy::too_many_arguments)]
fn mint_id_token(
    issuer: &str,
    audience: &str,
    email: &str,
    groups: Vec<String>,
    nonce: &Nonce,
    expires_in_secs: i64,
    key: &CoreRsaPrivateSigningKey,
) -> GroupsIdToken {
    let access_token = AccessToken::new("test-access-token".into());
    // Generic `IdToken::new` parameterized over our `GroupsClaims`, so the
    // signed token carries the `groups` claim and is exactly the type the
    // production validator consumes — no coercion needed.
    GroupsIdToken::new(
        IdTokenClaims::new(
            IssuerUrl::new(issuer.into()).unwrap(),
            vec![Audience::new(audience.into())],
            Utc::now() + Duration::seconds(expires_in_secs),
            Utc::now() - Duration::seconds(60),
            StandardClaims::new(SubjectIdentifier::new("sub-123".into()))
                .set_email(Some(EndUserEmail::new(email.into())))
                .set_email_verified(Some(true)),
            GroupsClaims { groups },
        )
        .set_nonce(Some(nonce.clone())),
        key,
        CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
        Some(&access_token),
        None,
    )
    .expect("sign id token")
}

#[test]
fn id_token_good_token_accepted() {
    let nonce = Nonce::new_random();
    let tok = mint_id_token(ISSUER, CLIENT_ID, "alice@example.com", vec![], &nonce, 300, &signing_key());
    let claims = validate_id_token(&tok, &verifier(), &nonce).expect("good token must validate");
    assert_eq!(claims.email().unwrap().as_str(), "alice@example.com");
}

#[test]
fn id_token_expired_rejected() {
    let nonce = Nonce::new_random();
    // Expired 300s ago.
    let tok = mint_id_token(ISSUER, CLIENT_ID, "a@example.com", vec![], &nonce, -300, &signing_key());
    assert!(validate_id_token(&tok, &verifier(), &nonce).is_err(), "expired token must be rejected");
}

#[test]
fn id_token_wrong_audience_rejected() {
    let nonce = Nonce::new_random();
    let tok =
        mint_id_token(ISSUER, "some-other-client", "a@example.com", vec![], &nonce, 300, &signing_key());
    assert!(
        validate_id_token(&tok, &verifier(), &nonce).is_err(),
        "token for a different audience must be rejected"
    );
}

#[test]
fn id_token_bad_signature_rejected() {
    // Sign with a DIFFERENT key than the verifier trusts — its public half is
    // not in the verifier's JWKS, so signature verification must fail.
    let other_key =
        CoreRsaPrivateSigningKey::from_pem(OTHER_RSA_PEM, Some(JsonWebKeyId::new("attacker-key".into())))
            .expect("valid other RSA key");
    let nonce = Nonce::new_random();
    let tok = mint_id_token(ISSUER, CLIENT_ID, "a@example.com", vec![], &nonce, 300, &other_key);
    assert!(
        validate_id_token(&tok, &verifier(), &nonce).is_err(),
        "token signed by an untrusted key must be rejected"
    );
}

#[test]
fn id_token_bad_nonce_rejected() {
    let issued_nonce = Nonce::new_random();
    let tok =
        mint_id_token(ISSUER, CLIENT_ID, "a@example.com", vec![], &issued_nonce, 300, &signing_key());
    // Verify with a DIFFERENT nonce than was embedded.
    let expected_nonce = Nonce::new_random();
    assert!(
        validate_id_token(&tok, &verifier(), &expected_nonce).is_err(),
        "token whose nonce does not match must be rejected"
    );
}

// ── group → role mapping ─────────────────────────────────────────────────

fn cfg_with_maps() -> OidcCfg {
    let mut c = OidcCfg::default();
    c.group_role_map.insert("spendwall-admins".into(), "admin".into());
    c.group_role_map.insert("eng".into(), "member".into());
    c.group_role_map.insert("readonly".into(), "viewer".into());
    c.group_team_map.insert("team-research".into(), "research".into());
    c.group_team_map.insert("team-billing".into(), "billing".into());
    c
}

#[test]
fn group_role_mapping_basic() {
    let cfg = cfg_with_maps();
    assert_eq!(map_groups_to_role(&["spendwall-admins".into()], &cfg), Role::Admin);
    assert_eq!(map_groups_to_role(&["eng".into()], &cfg), Role::Member);
    assert_eq!(map_groups_to_role(&["readonly".into()], &cfg), Role::Viewer);
}

#[test]
fn group_role_mapping_highest_wins() {
    let cfg = cfg_with_maps();
    // Member + admin groups → admin (highest privilege wins).
    assert_eq!(map_groups_to_role(&["eng".into(), "spendwall-admins".into()], &cfg), Role::Admin);
    // Member + viewer → member.
    assert_eq!(map_groups_to_role(&["readonly".into(), "eng".into()], &cfg), Role::Member);
}

#[test]
fn group_role_mapping_no_match_is_viewer() {
    let cfg = cfg_with_maps();
    // No groups, or only unmapped groups → least privilege.
    assert_eq!(map_groups_to_role(&[], &cfg), Role::Viewer);
    assert_eq!(map_groups_to_role(&["random-group".into()], &cfg), Role::Viewer);
}

#[test]
fn group_team_name_mapping() {
    let cfg = cfg_with_maps();
    let teams = map_groups_to_team_names(&["team-research".into(), "eng".into()], &cfg);
    assert_eq!(teams, vec!["research".to_string()]); // eng is not a team group
    let both = map_groups_to_team_names(&["team-billing".into(), "team-research".into()], &cfg);
    assert_eq!(both, vec!["billing".to_string(), "research".to_string()]); // sorted+deduped
    let none = map_groups_to_team_names(&["eng".into()], &cfg);
    assert!(none.is_empty());
}

// ── JIT provisioning + reconciliation ────────────────────────────────────

async fn user_store() -> UserStore {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    std::mem::forget(dir);
    UserStore::new(pool)
}

#[tokio::test]
async fn jit_provisioning_creates_external_user_with_mapped_role() {
    let users = user_store().await;
    let p = provision_oidc_user(&users, "bob@example.com", Role::Member, vec!["research".into()])
        .await
        .unwrap();
    assert_eq!(p.user.username, "bob@example.com");
    assert_eq!(p.user.role, Role::Member);
    assert!(p.user.external, "JIT users must be flagged external (passwordless)");
    // The computed team names are surfaced for the teams-integration seam.
    assert_eq!(p.team_groups, vec!["research".to_string()]);

    // The row is persisted + readable like any other user.
    let found = users.find_by_username("bob@example.com").await.unwrap().unwrap();
    assert_eq!(found.role, Role::Member);
    assert!(found.external);
    // An external user cannot log in with a password (no usable hash).
    assert!(users.verify_login("bob@example.com", "anything").await.unwrap().is_none());
}

#[tokio::test]
async fn reconciliation_updates_role_on_relogin() {
    let users = user_store().await;
    // First login as a viewer.
    let first = provision_oidc_user(&users, "carol@example.com", Role::Viewer, vec![]).await.unwrap();
    assert_eq!(first.user.role, Role::Viewer);
    let id1 = first.user.id;

    // Re-login with new claims promoting to admin (IdP is source of truth).
    let second =
        provision_oidc_user(&users, "carol@example.com", Role::Admin, vec![]).await.unwrap();
    assert_eq!(second.user.role, Role::Admin, "role must be reconciled from current claims");
    assert_eq!(second.user.id, id1, "re-login must reuse the same user row, not create a new one");

    // Only one user exists.
    assert_eq!(users.count().await.unwrap(), 1);
}

#[tokio::test]
async fn reconciliation_noop_when_role_unchanged() {
    let users = user_store().await;
    let first = provision_oidc_user(&users, "dan@example.com", Role::Member, vec![]).await.unwrap();
    let second = provision_oidc_user(&users, "dan@example.com", Role::Member, vec![]).await.unwrap();
    assert_eq!(second.user.id, first.user.id);
    assert_eq!(second.user.role, Role::Member);
    assert_eq!(users.count().await.unwrap(), 1);
}

#[tokio::test]
async fn sso_team_assignment_resolves_known_names_and_skips_unknown() {
    // Shared pool so the user and the teams live in one DB.
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    std::mem::forget(dir);
    let users = UserStore::new(pool.clone());
    let teams = spendwall_auth::TeamStore::new(pool);

    let research = teams.create_team("research").await.unwrap();
    teams.create_team("platform").await.unwrap();
    let u = provision_oidc_user(&users, "eve@example.com", Role::Member, vec![]).await.unwrap();

    // "research" exists → resolved; "ghost" doesn't → skipped (fail-closed).
    crate::oidc::assign_teams_from_groups(
        &teams,
        u.user.id,
        &["research".to_string(), "ghost".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(teams.team_ids_for(u.user.id).await.unwrap(), vec![research.id]);

    // Replace-semantics: re-running with an empty set (IdP authoritative for a
    // user now in no mapped group) clears the membership.
    crate::oidc::assign_teams_from_groups(&teams, u.user.id, &[]).await.unwrap();
    assert!(teams.team_ids_for(u.user.id).await.unwrap().is_empty());
}

/// A second, independently-generated PKCS#1 RSA key used only by the
/// bad-signature test. Its public half is deliberately NOT in the verifier's
/// JWKS, so a token it signs must fail signature verification.
const OTHER_RSA_PEM: &str = include_str!("test_fixtures_oidc_rsa_attacker.pem");
