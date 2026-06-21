#![cfg(unix)]
// UDS-over-hyperlocal e2e is Unix-only (Windows transport is a named pipe)
// Tier 2 — admin role-management E2E (closes the RBAC admin gap).
//
// Proves the new admin user-management surface:
//   - GET  /api/users               — admin-only (member + viewer → 403)
//   - POST /api/users/{u}/role       — admin-only (member + viewer → 403)
//   - admin can list users and change a user's role (persists)
//   - the last-admin-demotion guard returns 409 and leaves the role unchanged
//   - SDK /v1/users with role:"member" yields a member
//
// Mirrors `rbac_e2e.rs`: each role's requests run through the full panel router
// (session + CSRF + access middleware) against a live `TestDaemon`, exercising
// the real `require_session` → `ResolvedSessionUser` → `authz` path.
#![allow(non_snake_case)]

use hyperlocal::Uri as UnixUri;
use spendwall_auth::Role;
use spendwall_integration::TestDaemon;

/// A reqwest client carrying a signed session cookie for a fresh user of `role`.
async fn client_for_role(d: &TestDaemon, username: &str, role: Role) -> reqwest::Client {
    let user = d.state.users.create(username, "password_password", role).await.unwrap();
    let sess = d.state.sessions.create(user.id).await.unwrap();
    let signed = spendwall_auth::cookie::sign(&sess.id, &d.state.session_secret);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::COOKIE, format!("spendwall_session={signed}").parse().unwrap());
    reqwest::Client::builder().default_headers(headers).build().unwrap()
}

/// Fetch a fresh CSRF token (issued on `/api/auth/check`).
async fn csrf(client: &reqwest::Client, base: &str) -> String {
    let v: serde_json::Value =
        client.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    v["csrf_token"].as_str().unwrap().to_string()
}

/// Non-admins (member AND viewer) are 403 on both GET /api/users and
/// POST /api/users/{u}/role.
#[tokio::test]
async fn role_mgmt__non_admin_forbidden() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();

    for (name, role) in [("rm_member", Role::Member), ("rm_viewer", Role::Viewer)] {
        let client = client_for_role(&d, name, role).await;
        let token = csrf(&client, &base).await;

        let list = client.get(format!("{base}/api/users")).send().await.unwrap().status().as_u16();
        assert_eq!(list, 403, "{name} must be 403 on GET /api/users");

        let set = client
            .post(format!("{base}/api/users/anyone/role"))
            .header("x-csrf-token", &token)
            .json(&serde_json::json!({ "role": "viewer" }))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        assert_eq!(set, 403, "{name} must be 403 on POST /api/users/{{u}}/role");
    }
    d.shutdown().await;
}

/// Admin can list users and change a user's role; the change persists in the store.
#[tokio::test]
async fn role_mgmt__admin_lists_and_changes_role() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();

    // A second user to demote (keeps an admin around so the last-admin guard
    // doesn't fire). `target` starts as a viewer.
    d.state.users.create("rm_target", "password_password", Role::Viewer).await.unwrap();
    let admin = client_for_role(&d, "rm_admin", Role::Admin).await;
    let token = csrf(&admin, &base).await;

    // List returns rows including username + role + external.
    let body: serde_json::Value =
        admin.get(format!("{base}/api/users")).send().await.unwrap().json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    let target_row = rows.iter().find(|r| r["username"] == "rm_target").unwrap();
    assert_eq!(target_row["role"], "viewer");
    assert_eq!(target_row["external"], false);

    // Promote the viewer to member.
    let status = admin
        .post(format!("{base}/api/users/rm_target/role"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "role": "member" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 200);

    // The change persisted in the store.
    let after = d.state.users.find_by_username("rm_target").await.unwrap().unwrap();
    assert_eq!(after.role, Role::Member);
    d.shutdown().await;
}

/// 404 when the target user does not exist.
#[tokio::test]
async fn role_mgmt__unknown_user_404() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let admin = client_for_role(&d, "rm_admin404", Role::Admin).await;
    let token = csrf(&admin, &base).await;

    let status = admin
        .post(format!("{base}/api/users/ghost/role"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "role": "member" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 404);
    d.shutdown().await;
}

/// The last-admin-demotion guard returns 409 and leaves the role unchanged.
#[tokio::test]
async fn role_mgmt__last_admin_demotion_blocked() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();

    // The ONLY admin in the instance is the caller themselves; demoting them
    // would drop the admin count to zero.
    let admin = client_for_role(&d, "rm_solo_admin", Role::Admin).await;
    // A couple of non-admins so the store isn't a single-user instance, proving
    // the guard counts *admins*, not *users*.
    d.state.users.create("rm_v1", "password_password", Role::Viewer).await.unwrap();
    d.state.users.create("rm_m1", "password_password", Role::Member).await.unwrap();
    let token = csrf(&admin, &base).await;

    let status = admin
        .post(format!("{base}/api/users/rm_solo_admin/role"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "role": "member" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 409, "demoting the last admin must be refused");

    // The role is unchanged — still admin.
    let still = d.state.users.find_by_username("rm_solo_admin").await.unwrap().unwrap();
    assert_eq!(still.role, Role::Admin);
    d.shutdown().await;
}

/// A second admin makes the demotion allowed (proves the guard is per-count,
/// not a blanket "admins can't be demoted" rule).
#[tokio::test]
async fn role_mgmt__demote_admin_allowed_when_another_exists() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();

    let admin = client_for_role(&d, "rm_admin_a", Role::Admin).await;
    d.state.users.create("rm_admin_b", "password_password", Role::Admin).await.unwrap();
    let token = csrf(&admin, &base).await;

    // Demote the *other* admin (rm_admin_b) — two admins exist, so this is fine.
    let status = admin
        .post(format!("{base}/api/users/rm_admin_b/role"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "role": "member" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 200);
    let b = d.state.users.find_by_username("rm_admin_b").await.unwrap().unwrap();
    assert_eq!(b.role, Role::Member);
    d.shutdown().await;
}

/// `create_user` over the SDK/UDS with `role:"member"` yields a member.
#[tokio::test]
async fn role_mgmt__sdk_create_user_with_member_role() {
    let d = TestDaemon::start().await.unwrap();

    let client: hyper_util::client::legacy::Client<
        hyperlocal::UnixConnector,
        http_body_util::Full<bytes::Bytes>,
    > = {
        use hyperlocal::UnixClientExt;
        hyper_util::client::legacy::Client::unix()
    };
    let url: hyper::Uri = UnixUri::new(&d.uds_path, "/v1/users").into();
    let payload = serde_json::to_vec(&serde_json::json!({
        "username": "sdk_member",
        "password": "password_password",
        "role": "member"
    }))
    .unwrap();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(url)
        .header("authorization", format!("Bearer {}", d.bearer))
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(payload)))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    assert_eq!(resp.status(), 201);

    let created = d.state.users.find_by_username("sdk_member").await.unwrap().unwrap();
    assert_eq!(created.role, Role::Member, "SDK create_user with role:member must yield a member");

    // And the default (no role field) still yields admin (back-compat).
    let url2: hyper::Uri = UnixUri::new(&d.uds_path, "/v1/users").into();
    let payload2 = serde_json::to_vec(&serde_json::json!({
        "username": "sdk_default",
        "password": "password_password"
    }))
    .unwrap();
    let req2 = hyper::Request::builder()
        .method("POST")
        .uri(url2)
        .header("authorization", format!("Bearer {}", d.bearer))
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(payload2)))
        .unwrap();
    let resp2 = client.request(req2).await.unwrap();
    assert_eq!(resp2.status(), 201);
    let dflt = d.state.users.find_by_username("sdk_default").await.unwrap().unwrap();
    assert_eq!(dflt.role, Role::Admin, "SDK create_user without role must default to admin");

    d.shutdown().await;
}
