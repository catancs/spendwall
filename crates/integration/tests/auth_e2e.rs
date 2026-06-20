// Double-underscore test names follow the project convention for nextest
// filtering on the domain prefix (e.g. `auth_e2e`).
#![allow(non_snake_case)]

// Auth end-to-end integration tests covering the four named flows from spec §8:
//   first-run-setup, returning-login, brute-force-lockout, session-gated access,
//   and logout — plus session-survives-restart (proves design A1).
//
// Each named-flow test spins up its own TestDaemon (independent TCP listener +
// in-memory pool) so that rate-limiter state and user tables never leak across
// tests.  The restart test operates directly on the auth stores (no HTTP needed).

use spendwall_integration::TestDaemon;

// ── helpers ──────────────────────────────────────────────────────────────────

/// Build a reqwest client that persists cookies across requests (cookie jar
/// enabled). This is the cleanest way to replicate browser cookie behaviour:
/// after a Set-Cookie from /api/auth/setup or /api/auth/login the cookie is
/// automatically sent on subsequent requests.
fn cookie_client() -> reqwest::Client {
    reqwest::Client::builder().cookie_store(true).build().expect("reqwest client")
}

/// GET /api/auth/check and return (mode, csrf_token). Panics on non-200.
async fn auth_check(client: &reqwest::Client, base: &str) -> (String, String) {
    let url = format!("{base}/api/auth/check");
    let v: serde_json::Value = client.get(&url).send().await.unwrap().json().await.unwrap();
    let mode = v["mode"].as_str().unwrap().to_string();
    let csrf = v["csrf_token"].as_str().unwrap().to_string();
    (mode, csrf)
}

// ── flow 1: first-run-setup ───────────────────────────────────────────────────

/// first-run-setup:
///   • /api/auth/check returns "open" with 0 users
///   • POST /api/auth/setup → 200 + Set-Cookie
///   • /api/auth/check → "login"
///   • second POST /api/auth/setup → 409
#[tokio::test]
async fn auth_e2e__first_run_setup() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = cookie_client();

    // 1a. Fresh daemon: no users → mode "open".
    let (mode, csrf) = auth_check(&client, &base).await;
    assert_eq!(mode, "open", "expected open before any user exists");

    // 1b. Setup creates the first admin → 200 + cookie.
    let setup_url = format!("{base}/api/auth/setup");
    let resp = client
        .post(&setup_url)
        .header("x-csrf-token", &csrf)
        .json(&serde_json::json!({"username": "admin", "password": "hunter2hunter2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "setup should succeed with 200");
    // The response must carry a Set-Cookie header.
    assert!(resp.headers().contains_key("set-cookie"), "setup should issue a session cookie");

    // 1c. After setup the daemon flips to login mode.
    let (mode, _) = auth_check(&client, &base).await;
    assert_eq!(mode, "login", "expected login mode after first user created");

    // 1d. A second setup attempt → 409 Conflict.
    // Need a fresh csrf token; the cookie jar already holds the session.
    let (_, csrf2) = auth_check(&client, &base).await;
    let resp2 = client
        .post(&setup_url)
        .header("x-csrf-token", &csrf2)
        .json(&serde_json::json!({"username": "admin2", "password": "hunter2hunter2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status().as_u16(), 409, "second setup must be rejected with 409");

    d.shutdown().await;
}

// ── flow 2: returning-login ───────────────────────────────────────────────────

/// returning-login:
///   • wrong password → 401
///   • after 5 failures the 6th attempt → 429 (brute-force-lockout)
///   • correct password → 200 + cookie
///
/// All requests originate from the loopback address (TestDaemon binds
/// 127.0.0.1:0), so the rate-limiter keys on 127.0.0.1. We use a fresh daemon
/// so the failure counter starts at zero.
#[tokio::test]
async fn auth_e2e__returning_login() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = cookie_client();

    // Pre-populate: create the first user via setup.
    let (_, csrf) = auth_check(&client, &base).await;
    let setup_resp = client
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &csrf)
        .json(&serde_json::json!({"username": "alice", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();
    assert_eq!(setup_resp.status().as_u16(), 200);

    // Use a fresh client (no existing session) for the login tests.
    let login_client = cookie_client();
    let login_url = format!("{base}/api/auth/login");

    // 2a. Wrong password → 401 (first failure).
    let (_, csrf) = auth_check(&login_client, &base).await;
    let r = login_client
        .post(&login_url)
        .header("x-csrf-token", &csrf)
        .json(&serde_json::json!({"username": "alice", "password": "wrong1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401, "wrong password should give 401");

    // 2b. Repeat until 5 failures total. Each needs a fresh CSRF token because
    // each GET /api/auth/check issues one single-use token.
    for _ in 2..=5 {
        let (_, csrf) = auth_check(&login_client, &base).await;
        let r = login_client
            .post(&login_url)
            .header("x-csrf-token", &csrf)
            .json(&serde_json::json!({"username": "alice", "password": "wrong_pw_x"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 401);
    }

    // 2c. 6th attempt from the same IP → 429 Too Many Requests.
    let (_, csrf) = auth_check(&login_client, &base).await;
    let r6 = login_client
        .post(&login_url)
        .header("x-csrf-token", &csrf)
        .json(&serde_json::json!({"username": "alice", "password": "wrong_pw_x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r6.status().as_u16(), 429, "6th failure should be rate-limited (429)");

    // 2d. Correct password → 200 + cookie.  Use a distinct client (different
    // effective "IP slot" from perspective of CSRF; rate-limiter still keys on
    // the same 127.0.0.1, but the window is 900 s and we just used our 5
    // failures from one client — a new daemon would be cleanest, so we reset).
    //
    // Actually: the rate-limit is already exhausted for 127.0.0.1 on *this*
    // daemon. We prove the correct-login flow on a fresh daemon to avoid flakiness.
    let d2 = TestDaemon::start().await.unwrap();
    let base2 = d2.base_url();
    let good_client = cookie_client();

    // Setup on the fresh daemon.
    let (_, csrf0) = auth_check(&good_client, &base2).await;
    good_client
        .post(format!("{base2}/api/auth/setup"))
        .header("x-csrf-token", &csrf0)
        .json(&serde_json::json!({"username": "bob", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();

    // Correct login on the fresh daemon.
    let fresh_login_client = cookie_client();
    let (_, csrf_ok) = auth_check(&fresh_login_client, &base2).await;
    let resp_ok = fresh_login_client
        .post(format!("{base2}/api/auth/login"))
        .header("x-csrf-token", &csrf_ok)
        .json(&serde_json::json!({"username": "bob", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_ok.status().as_u16(), 200, "correct password should give 200");
    assert!(resp_ok.headers().contains_key("set-cookie"), "successful login should issue a cookie");

    d.shutdown().await;
    d2.shutdown().await;
}

// ── flow 3: session-gated access ─────────────────────────────────────────────

/// session-gated access:
///   • with a valid session cookie, GET /api/spend/period_total → 200
///   • with NO cookie → 401
///   • exempt routes (/api/auth/check) reachable without a cookie
#[tokio::test]
async fn auth_e2e__session_gated_access() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();

    // 3a. GET /api/spend/period_total without any session → 401.
    // (No users yet, so auth state is "open" — no gating yet. We must first
    // create a user to flip to login mode.)
    let no_auth_client = cookie_client();
    let (_, csrf) = auth_check(&no_auth_client, &base).await;
    no_auth_client
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &csrf)
        .json(&serde_json::json!({"username": "eve", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();

    // 3b. Now that login mode is active, a client with NO cookie → 401.
    let no_cookie_client = cookie_client();
    let resp_no_auth =
        no_cookie_client.get(format!("{base}/api/spend/period_total?since_minutes=60")).send().await.unwrap();
    assert_eq!(resp_no_auth.status().as_u16(), 401, "unauthenticated access to spend endpoint should be 401");

    // 3c. With a valid session cookie → 200.
    // `no_auth_client` still holds the cookie from the setup call (auto-login).
    let resp_authed =
        no_auth_client.get(format!("{base}/api/spend/period_total?since_minutes=60")).send().await.unwrap();
    assert_eq!(resp_authed.status().as_u16(), 200, "authenticated access to spend endpoint should be 200");

    // 3d. Exempt routes are always reachable without a session.
    let resp_check = no_cookie_client.get(format!("{base}/api/auth/check")).send().await.unwrap();
    assert_eq!(resp_check.status().as_u16(), 200, "/api/auth/check must be reachable without a session");

    d.shutdown().await;
}

// ── flow 4: logout ────────────────────────────────────────────────────────────

/// logout:
///   • POST /api/auth/logout → 200, cookie cleared (Max-Age=0)
///   • reusing the old cookie value → 401
#[tokio::test]
async fn auth_e2e__logout() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = cookie_client();

    // Setup and auto-login.
    let (_, csrf) = auth_check(&client, &base).await;
    client
        .post(format!("{base}/api/auth/setup"))
        .header("x-csrf-token", &csrf)
        .json(&serde_json::json!({"username": "grace", "password": "correct_password_xx"}))
        .send()
        .await
        .unwrap();

    // Confirm we have a valid session by hitting a protected endpoint.
    let r = client.get(format!("{base}/api/spend/period_total?since_minutes=60")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "should be authenticated before logout");

    // Extract the raw cookie value before logout so we can replay it manually.
    // reqwest's cookie jar will clear the cookie after Max-Age=0; we need the
    // raw value to prove it no longer works.
    //
    // Use the state directly: validate the session in the store, get its id.
    let sessions_before = d.state.sessions.list().await.unwrap();
    assert_eq!(sessions_before.len(), 1, "should have exactly one active session");
    let session_id = sessions_before[0].id.clone();
    let signed_cookie = spendwall_auth::cookie::sign(&session_id, &d.state.session_secret);

    // Logout.
    let (_, csrf_logout) = auth_check(&client, &base).await;
    let logout_resp = client
        .post(format!("{base}/api/auth/logout"))
        .header("x-csrf-token", &csrf_logout)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_resp.status().as_u16(), 200, "logout should return 200");
    // The Set-Cookie header must clear the cookie (Max-Age=0).
    let set_cookie_hdr = logout_resp.headers().get("set-cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(
        set_cookie_hdr.contains("Max-Age=0"),
        "logout Set-Cookie header must have Max-Age=0; got: {set_cookie_hdr}"
    );

    // After logout, the session is deleted from the store.
    assert!(
        d.state.sessions.validate(&session_id).await.unwrap().is_none(),
        "session must be invalidated after logout"
    );

    // Replaying the old cookie manually → 401.
    let stale_client = reqwest::Client::builder().build().unwrap();
    let r_stale = stale_client
        .get(format!("{base}/api/spend/period_total?since_minutes=60"))
        .header("cookie", format!("spendwall_session={signed_cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_stale.status().as_u16(), 401, "replaying an invalidated session cookie should return 401");

    d.shutdown().await;
}

// ── flow 5: session survives restart (proves design A1) ───────────────────────

/// session-survives-restart:
///   Create a user + session against a pool backed by a real FILE path.
///   Drop the stores. Reopen the pool at the same path. Rebuild SessionStore.
///   Assert the session still validates.
///
/// This proves the SQLite-store choice (design A1): sessions are durable across
/// daemon restarts, not lost in memory.
#[tokio::test]
async fn auth_e2e__session_survives_restart() {
    use spendwall_audit::{migrations::run_migrations, open_pool};
    use spendwall_auth::{SessionStore, UserStore};

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("auth_restart.db");

    // ── Phase 1: open pool, create user + session ───────────────────────────
    let pool1 = open_pool(&db_path).await.unwrap();
    run_migrations(&pool1).await.unwrap();

    let users1 = UserStore::new(pool1.clone());
    let sessions1 = SessionStore::new(pool1.clone(), 86400);

    let user = users1.create("restart_user", "password_password", spendwall_auth::Role::Admin).await.unwrap();
    let sess = sessions1.create(user.id).await.unwrap();
    let session_id = sess.id.clone();

    // Sanity: session validates immediately.
    assert!(
        sessions1.validate(&session_id).await.unwrap().is_some(),
        "session should be valid right after creation"
    );

    // ── Phase 2: drop everything (simulates daemon shutdown) ─────────────────
    drop(sessions1);
    drop(users1);
    pool1.close().await;

    // ── Phase 3: reopen pool at same path (simulates daemon restart) ─────────
    let pool2 = open_pool(&db_path).await.unwrap();
    run_migrations(&pool2).await.unwrap(); // idempotent — migrations already applied

    let sessions2 = SessionStore::new(pool2.clone(), 86400);

    // ── Assert: session is still valid after "restart" ───────────────────────
    let validated = sessions2.validate(&session_id).await.unwrap();
    assert!(validated.is_some(), "session must survive a daemon restart (SQLite persistence — design A1)");
    assert_eq!(validated.unwrap().user_id, user.id, "validated session must belong to the original user");

    pool2.close().await;
}
