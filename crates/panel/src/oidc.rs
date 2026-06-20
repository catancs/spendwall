//! SSO via OIDC (Tier 2 Phase 2B, design §7).
//!
//! The auth-code + PKCE flow. All crypto — discovery, JWKS fetch, PKCE, and
//! ID-token validation (issuer / aud / exp / nonce / signature) — is delegated
//! to the `openidconnect` crate; we never hand-roll JWT verification.
//!
//! Two routes on the panel router:
//!   * `GET /api/auth/oidc/login`    — build the IdP authz URL (state + PKCE +
//!     nonce stashed in a short-TTL in-memory store), 302 to the IdP.
//!   * `GET /api/auth/oidc/callback` — verify state, exchange code, validate the
//!     ID token, extract email + groups, JIT-provision the user, mint a NORMAL
//!     cookie session (identical to a password login downstream).
//!
//! Password login keeps working; OIDC is just another way to mint a session.

use axum::{
    extract::{Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use openidconnect::core::{
    CoreAuthDisplay, CoreAuthPrompt, CoreAuthenticationFlow, CoreErrorResponseType, CoreGenderClaim,
    CoreJsonWebKey, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreProviderMetadata,
    CoreRevocableToken, CoreRevocationErrorResponse, CoreTokenIntrospectionResponse, CoreTokenType,
};
use openidconnect::{
    AdditionalClaims, AuthorizationCode, Client, ClientId, ClientSecret, CsrfToken,
    EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet, IdToken, IdTokenClaims,
    IdTokenFields, IdTokenVerifier, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, StandardErrorResponse, StandardTokenResponse,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use spendwall_auth::Role;
use spendwall_config::OidcCfg;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Extra ID-token claims we care about beyond the OIDC `StandardClaims`: the
/// `groups` array some IdPs (Okta/Azure/Auth0) emit when configured. Absent on
/// IdPs that don't emit groups → empty, which maps to the lowest role.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct GroupsClaims {
    #[serde(default)]
    pub groups: Vec<String>,
}
impl AdditionalClaims for GroupsClaims {}

/// ID-token fields parameterized over our `groups` claim (mirrors
/// `CoreIdTokenFields` with `GroupsClaims` swapped for `EmptyAdditionalClaims`).
type GroupsIdTokenFields = IdTokenFields<
    GroupsClaims,
    EmptyExtraTokenFields,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;

/// Token response carrying a `groups`-aware ID token.
type GroupsTokenResponse = StandardTokenResponse<GroupsIdTokenFields, CoreTokenType>;

/// ID token whose claims include `groups`.
type GroupsIdToken =
    IdToken<GroupsClaims, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;

/// ID-token claims including `groups`.
type GroupsIdTokenClaims = IdTokenClaims<GroupsClaims, CoreGenderClaim>;

/// The OIDC verifier (same as `CoreIdTokenVerifier` — the verifier type does
/// not depend on the additional-claims type).
type GroupsIdTokenVerifier<'a> = IdTokenVerifier<'a, CoreJsonWebKey>;

/// Our OIDC client parameterized over `GroupsClaims`, generic over the endpoint
/// typestate so the same alias names both the pre-construction (`EndpointNotSet`
/// defaults, where `from_provider_metadata` lives) and post-discovery shapes.
type GroupsClient<
    HasAuthUrl = EndpointNotSet,
    HasDeviceAuthUrl = EndpointNotSet,
    HasIntrospectionUrl = EndpointNotSet,
    HasRevocationUrl = EndpointNotSet,
    HasTokenUrl = EndpointNotSet,
    HasUserInfoUrl = EndpointNotSet,
> = Client<
    GroupsClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    GroupsTokenResponse,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    HasAuthUrl,
    HasDeviceAuthUrl,
    HasIntrospectionUrl,
    HasRevocationUrl,
    HasTokenUrl,
    HasUserInfoUrl,
>;

/// The post-discovery client shape `from_provider_metadata` + `set_redirect_uri`
/// produce: auth endpoint `EndpointSet`; device-auth/introspection/revocation
/// `EndpointNotSet` (the OIDC discovery metadata type carries no such builders);
/// token + userinfo `EndpointMaybeSet` (present-if-discovered). Order is
/// (auth, device-auth, introspection, revocation, token, userinfo).
type GroupsClientReady = GroupsClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// In-memory, short-TTL store of in-flight OIDC handshakes, keyed by the `state`
/// param. Mirrors the existing `CsrfStore` pattern (parking_lot + TTL sweep on
/// access). Holds the PKCE verifier + nonce the callback needs to complete and
/// validate the exchange. A flow is single-use: `take` removes it.
pub struct OidcFlowStore {
    flows: Mutex<HashMap<String, (PkceCodeVerifier, Nonce, Instant)>>,
    ttl: Duration,
}

impl OidcFlowStore {
    pub fn new(ttl_secs: u64) -> Self {
        Self { flows: Mutex::new(HashMap::new()), ttl: Duration::from_secs(ttl_secs) }
    }

    fn insert(&self, state: String, verifier: PkceCodeVerifier, nonce: Nonce) {
        let mut g = self.flows.lock();
        let now = Instant::now();
        g.retain(|_, (_, _, ts)| now.duration_since(*ts) < self.ttl);
        g.insert(state, (verifier, nonce, now));
    }

    /// Single-use: removes and returns the flow if present and unexpired.
    fn take(&self, state: &str) -> Option<(PkceCodeVerifier, Nonce)> {
        let mut g = self.flows.lock();
        let now = Instant::now();
        g.retain(|_, (_, _, ts)| now.duration_since(*ts) < self.ttl);
        g.remove(state).map(|(v, n, _)| (v, n))
    }
}

/// Map a user's IdP group memberships to a global role via the config table.
/// A user in *any* group mapped to a higher role gets that higher role
/// (admin > member > viewer). A user in no mapped group falls back to
/// `Viewer` (least privilege) — they can log in but see only a read-only view
/// until an admin assigns them or a group mapping is added.
///
/// Pure function (no IO) so it is exhaustively unit-testable.
pub fn map_groups_to_role(groups: &[String], cfg: &OidcCfg) -> Role {
    let mut best: Option<Role> = None;
    for g in groups {
        if let Some(role_str) = cfg.group_role_map.get(g) {
            let r = Role::parse(role_str);
            best = Some(match best {
                Some(cur) => max_role(cur, r),
                None => r,
            });
        }
    }
    best.unwrap_or(Role::Viewer)
}

/// Higher-privilege wins: admin > member > viewer.
fn max_role(a: Role, b: Role) -> Role {
    fn rank(r: Role) -> u8 {
        match r {
            Role::Admin => 2,
            Role::Member => 1,
            Role::Viewer => 0,
        }
    }
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

/// Resolve the desired team set from the user's groups via the config
/// group→team map. Returns the *team names* (not ids) the user should belong
/// to. The actual membership write is deferred — see [`provision_oidc_user`].
pub fn map_groups_to_team_names(groups: &[String], cfg: &OidcCfg) -> Vec<String> {
    let mut teams: Vec<String> = groups
        .iter()
        .filter_map(|g| cfg.group_team_map.get(g).cloned())
        .collect();
    teams.sort();
    teams.dedup();
    teams
}

/// Outcome of JIT provisioning — the user row that now backs the session, plus
/// the computed team names the integration step will turn into memberships.
#[derive(Debug, Clone)]
pub struct ProvisionedUser {
    pub user: spendwall_auth::User,
    /// Team NAMES the user should be a member of, computed from group claims.
    /// Exposed (not written) so the Tier 2 teams integration can resolve names
    /// → ids and write memberships. See the TODO in [`provision_oidc_user`].
    pub team_groups: Vec<String>,
}

/// THE single JIT-provisioning seam (Tier 2 §7 / dependency note).
///
/// First OIDC login → create a passwordless `external` user with the
/// group-mapped role. Re-login → reconcile the role from the *current* claims
/// (the IdP is the source of truth) and return the existing row.
///
/// Team memberships are intentionally NOT written here: the `teams` /
/// `team_members` tables are built by the parallel Phase 2A and do not exist in
/// this worktree. We compute `team_groups` and hand them back so the
/// integration step can wire them. DO NOT add a team write here without the
/// tables — see the `TODO(tier2-integration)` below.
pub async fn provision_oidc_user(
    users: &spendwall_auth::UserStore,
    email: &str,
    role: Role,
    team_groups: Vec<String>,
) -> anyhow::Result<ProvisionedUser> {
    // Username = email (IdP-asserted, unique per the IdP). Case-insensitive
    // unique index on `users.username` dedups re-logins.
    let user = match users.find_by_username(email).await? {
        Some(existing) => {
            // Reconcile role from current claims if it drifted (IdP source of
            // truth). `set_role` is a no-op when unchanged.
            if existing.role != role {
                users.set_role(email, role).await?;
            }
            // Re-read so the returned row carries the reconciled role.
            users.find_by_id(existing.id).await?.unwrap_or(existing)
        }
        None => match users.create_external(email, role).await {
            Ok(u) => u,
            Err(spendwall_auth::CreateError::DuplicateUsername) => {
                // Race: created between the find and the insert. Re-fetch.
                users
                    .find_by_username(email)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("user vanished after duplicate-username race"))?
            }
            Err(spendwall_auth::CreateError::Other(e)) => return Err(e),
        },
    };

    // Team memberships are written by the caller via `assign_teams_from_groups`
    // (Tier 2 integration), gated on a configured group→team map — kept out of
    // this fn so provisioning stays role-only and its unit tests need no teams DB.
    Ok(ProvisionedUser { user, team_groups })
}

/// Tier 2 integration seam (resolves the former `TODO(tier2-integration)`):
/// resolve the group-derived team NAMES → existing team ids and replace the
/// user's membership set, keeping the IdP authoritative. Unknown names are
/// skipped (fail-closed: never auto-create teams from IdP claim strings). The
/// caller invokes this only when a group→team map is configured — see
/// [`oidc_callback`]. Replace-semantics means an empty `team_names` clears the
/// user's teams, which is correct when the map IS configured but the user is in
/// no mapped group.
pub async fn assign_teams_from_groups(
    teams: &spendwall_auth::TeamStore,
    user_id: i64,
    team_names: &[String],
) -> anyhow::Result<()> {
    let ids: Vec<i64> = if team_names.is_empty() {
        Vec::new()
    } else {
        let by_name: std::collections::HashMap<String, i64> =
            teams.list_teams().await?.into_iter().map(|t| (t.name, t.id)).collect();
        team_names.iter().filter_map(|n| by_name.get(n).copied()).collect()
    };
    teams.set_memberships(user_id, &ids).await
}

// ── HTTP routes ──────────────────────────────────────────────────────────

/// Build a non-redirect-following reqwest client (SSRF-safe: OIDC redirects
/// must never be auto-followed).
fn http_client() -> reqwest::Result<reqwest::Client> {
    reqwest::ClientBuilder::new().redirect(reqwest::redirect::Policy::none()).build()
}

/// Discover provider metadata + JWKS and build the configured OIDC client
/// (parameterized over our `groups` claim). Performs network discovery against
/// the issuer, so it is only called inside the login/callback handlers.
async fn build_client(cfg: &OidcCfg, http: &reqwest::Client) -> anyhow::Result<GroupsClientReady> {
    let metadata =
        CoreProviderMetadata::discover_async(IssuerUrl::new(cfg.issuer_url.clone())?, http).await?;
    // `from_provider_metadata` lives on the all-`EndpointNotSet` base alias.
    let client = GroupsClient::from_provider_metadata(
        metadata,
        ClientId::new(cfg.client_id.clone()),
        Some(ClientSecret::new(cfg.client_secret.clone())),
    )
    .set_redirect_uri(RedirectUrl::new(cfg.redirect_url.clone())?);
    Ok(client)
}

/// GET /api/auth/oidc/login — start the auth-code + PKCE flow.
pub async fn oidc_login(State(st): State<crate::state::AppState>) -> Response {
    let cfg = st.config.load().auth.oidc.clone();
    if !cfg.enabled {
        return (StatusCode::NOT_FOUND, "sso disabled").into_response();
    }
    let http = match http_client() {
        Ok(h) => h,
        Err(e) => {
            tracing::error!("oidc http client: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sso client error").into_response();
        }
    };
    let client = match build_client(&cfg, &http).await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("oidc discovery failed: {e}");
            return (StatusCode::BAD_GATEWAY, "sso provider unreachable").into_response();
        }
    };

    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let mut req = client.authorize_url(
        CoreAuthenticationFlow::AuthorizationCode,
        CsrfToken::new_random,
        Nonce::new_random,
    );
    for scope in cfg.scopes.split_whitespace() {
        if scope != "openid" {
            // `openid` is always added by the library; avoid a duplicate.
            req = req.add_scope(Scope::new(scope.to_string()));
        }
    }
    let (auth_url, csrf_token, nonce) = req.set_pkce_challenge(pkce_challenge).url();

    st.oidc_flows.insert(csrf_token.secret().clone(), pkce_verifier, nonce);

    (StatusCode::FOUND, [(header::LOCATION, auth_url.to_string())]).into_response()
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

/// GET /api/auth/oidc/callback — finish the flow, validate the token, provision.
pub async fn oidc_callback(
    State(st): State<crate::state::AppState>,
    ctx: axum::extract::Extension<crate::client_context::ClientContext>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let cfg = st.config.load().auth.oidc.clone();
    if !cfg.enabled {
        return (StatusCode::NOT_FOUND, "sso disabled").into_response();
    }
    if let Some(err) = q.error {
        return (StatusCode::BAD_REQUEST, format!("sso error: {err}")).into_response();
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return (StatusCode::BAD_REQUEST, "missing code/state").into_response();
    };

    // CSRF: the state must match an in-flight flow we issued. Single-use take.
    let Some((pkce_verifier, nonce)) = st.oidc_flows.take(&state) else {
        return (StatusCode::BAD_REQUEST, "unknown or expired state").into_response();
    };

    let http = match http_client() {
        Ok(h) => h,
        Err(e) => {
            tracing::error!("oidc http client: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sso client error").into_response();
        }
    };
    let client = match build_client(&cfg, &http).await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("oidc discovery failed: {e}");
            return (StatusCode::BAD_GATEWAY, "sso provider unreachable").into_response();
        }
    };

    let token_response: GroupsTokenResponse = match client.exchange_code(AuthorizationCode::new(code))
    {
        Ok(req) => match req.set_pkce_verifier(pkce_verifier).request_async(&http).await {
            Ok(t) => t,
            Err(e) => {
                tracing::error!("oidc code exchange failed: {e}");
                return (StatusCode::UNAUTHORIZED, "sso code exchange failed").into_response();
            }
        },
        Err(e) => {
            tracing::error!("oidc exchange config error: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sso misconfigured").into_response();
        }
    };

    let id_token = match openidconnect::TokenResponse::id_token(&token_response) {
        Some(t) => t,
        None => return (StatusCode::UNAUTHORIZED, "no id token in response").into_response(),
    };

    let verifier = client.id_token_verifier();
    let claims = match validate_id_token(id_token, &verifier, &nonce) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("oidc id-token validation failed: {e}");
            return (StatusCode::UNAUTHORIZED, "sso token invalid").into_response();
        }
    };

    let email = match claims.email() {
        Some(e) => e.as_str().to_string(),
        None => return (StatusCode::UNAUTHORIZED, "id token has no email claim").into_response(),
    };
    let groups = &claims.additional_claims().groups;
    let role = map_groups_to_role(groups, &cfg);
    let team_groups = map_groups_to_team_names(groups, &cfg);

    let provisioned = match provision_oidc_user(&st.users, &email, role, team_groups).await {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("oidc provisioning failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sso provisioning failed").into_response();
        }
    };

    // Tier 2 integration: when the admin has configured an SSO group→team map,
    // the IdP is authoritative for this user's team set (replace-semantics).
    // When no map is configured, leave memberships to manual admin management so
    // a login never silently wipes hand-assigned teams.
    if !cfg.group_team_map.is_empty() {
        if let Err(e) =
            assign_teams_from_groups(&st.teams, provisioned.user.id, &provisioned.team_groups).await
        {
            tracing::error!("oidc team assignment failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sso team assignment failed").into_response();
        }
    }

    // Mint a NORMAL cookie session — downstream RBAC/visibility is identical to
    // a password user (Tier 2 §7).
    mint_session_and_redirect(&st, provisioned.user.id, ctx.is_https).await
}

/// Validate an ID token offline using the supplied verifier + expected nonce.
/// Factored out so tests inject a verifier built from a test JWK set without
/// any network. Returns the typed claims (incl. our `groups`) on success;
/// errors on expired / wrong-aud / bad-signature / bad-nonce — the library
/// performs all of those checks inside `claims()`.
pub fn validate_id_token<'a>(
    id_token: &'a GroupsIdToken,
    verifier: &GroupsIdTokenVerifier<'_>,
    nonce: &Nonce,
) -> Result<&'a GroupsIdTokenClaims, openidconnect::ClaimsVerificationError> {
    id_token.claims(verifier, nonce)
}

async fn mint_session_and_redirect(
    st: &crate::state::AppState,
    user_id: i64,
    https: bool,
) -> Response {
    let ttl = st.config.load().auth.session_ttl_secs;
    let sess = match st.sessions.create(user_id).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("oidc session create: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session failed").into_response();
        }
    };
    let cookie = spendwall_auth::cookie::sign(&sess.id, &st.session_secret);
    let secure = if https { "; Secure" } else { "" };
    let set_cookie = format!(
        "{}={cookie}; HttpOnly; SameSite=Lax; Path=/; Max-Age={ttl}{secure}",
        crate::login::SESSION_COOKIE
    );
    // SameSite=Lax (not Strict) on the OIDC session cookie: the browser arrives
    // here via a top-level cross-site GET redirect from the IdP, and a Strict
    // cookie would not be sent on that navigation, breaking first-load. Lax
    // still blocks the cookie on cross-site subrequests.
    (
        StatusCode::FOUND,
        [
            (header::SET_COOKIE, set_cookie),
            // Land the browser back on the SPA root, now authenticated.
            (header::LOCATION, "/".to_string()),
        ],
    )
        .into_response()
}
