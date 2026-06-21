#![cfg(unix)] // UDS-over-hyperlocal e2e is Unix-only (Windows transport is a named pipe)
//! End-to-end consume-later enforcement: an MCP-style pre-approval granted in
//! the panel becomes a budget that later /v1/policy/check calls draw down —
//! flipping approval_required to allowed without a human — until exhausted,
//! at which point the agent is re-gated. Also proves the observe-time
//! consumption→event backfill.

use spendwall_core::{Action, CapId, ScopePredicate};
use spendwall_integration::{DaemonOpts, TestDaemon};
use spendwall_policy::types::{Cap, Period};
use std::time::Duration;

async fn post_uds(
    socket: &std::path::Path,
    bearer: &str,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    use http_body_util::{BodyExt, Full};
    use hyperlocal::{UnixClientExt, Uri as UnixUri};
    let client = hyper_util::client::legacy::Client::unix();
    let uri: hyper::Uri = UnixUri::new(socket, path).into();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(Full::new(bytes::Bytes::from(serde_json::to_vec(&body).unwrap())))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

fn approval_cap() -> Cap {
    Cap {
        id: CapId::parse("approve-cap").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(Duration::from_secs(3600)),
        limit_cents: 1, // any non-zero estimate requires approval
        action: Action::RequireApproval,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    }
}

#[tokio::test]
async fn granted_preapproval_authorizes_checks_until_exhausted() {
    let d = TestDaemon::start_with(DaemonOpts { caps: vec![approval_cap()], ..Default::default() })
        .await
        .unwrap();
    let socket = d.sdk_socket().to_path_buf();
    let bearer = d.bearer().to_string();
    let base = d.base_url();
    let panel = reqwest::Client::builder().cookie_store(true).build().unwrap();

    // 1. Agent requests a scoped pre-approval (blocking, generous TTL).
    let (socket2, bearer2) = (socket.clone(), bearer.clone());
    let agent = tokio::spawn(async move {
        post_uds(
            &socket2,
            &bearer2,
            "/v1/approvals",
            serde_json::json!({
                "agent_id": "agent-1",
                "requested_action": "research sweep",
                "estimated_cost_cents": 1000,
                "ttl_seconds": 10,
                "provider": "anthropic",
                "model": "claude-*",
                "valid_for_seconds": 600
            }),
        )
        .await
    });

    // 2. Human grants it through the panel.
    let csrf: serde_json::Value =
        panel.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    let token = csrf["csrf_token"].as_str().unwrap().to_string();
    let approval_id = loop {
        let list: serde_json::Value =
            panel.get(format!("{base}/api/approvals")).send().await.unwrap().json().await.unwrap();
        if let Some(row) = list["rows"].as_array().and_then(|a| a.first()) {
            break row["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let r = panel
        .post(format!("{base}/api/approvals/{approval_id}/resolve"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "action": "granted" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let (status, body) = agent.await.unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["decision"], "granted");

    // 3. The grant now appears in the panel's grants list, fully armed.
    let list: serde_json::Value =
        panel.get(format!("{base}/api/approvals")).send().await.unwrap().json().await.unwrap();
    let grant = &list["grants"][0];
    assert_eq!(grant["id"], approval_id.as_str());
    assert_eq!(grant["remaining_cents"], 1000);

    // 4. First check (400¢): consumed, no human involved.
    let check = serde_json::json!({
        "agent_id": "agent-1", "provider": "anthropic",
        "model": "claude-3-5-sonnet-20241022", "tags": {}, "estimated_cost_cents": 400
    });
    let (s1, v1) = post_uds(&socket, &bearer, "/v1/policy/check", check.clone()).await;
    assert_eq!(s1, 200);
    assert_eq!(v1["decision"], "allowed");
    assert_eq!(v1["consumed_approval"]["approval_id"], approval_id.as_str());
    assert_eq!(v1["consumed_approval"]["remaining_cents"], 600);
    let consumption_id = v1["consumed_approval"]["consumption_id"].as_str().unwrap().to_string();

    // 5. Observe echoes consumption_id → event link backfilled.
    let (s_obs, _) = post_uds(
        &socket,
        &bearer,
        "/v1/spend/observe",
        serde_json::json!({
            "agent_id": "agent-1", "provider": "anthropic",
            "model": "claude-3-5-sonnet-20241022", "source": "sdk_ts",
            "input_tokens": 10, "output_tokens": 5, "estimated_cost_cents": 400,
            "decision": "allowed", "outcome": "success",
            "request_id": null, "upstream_status": null, "duration_ms": null,
            "consumption_id": consumption_id
        }),
    )
    .await;
    assert_eq!(s_obs, 204);
    let linked: (Option<String>,) =
        sqlx::query_as("SELECT request_id FROM approval_consumptions WHERE id = ?")
            .bind(&consumption_id)
            .fetch_one(&d.pool)
            .await
            .unwrap();
    assert!(linked.0.is_some(), "observe backfilled the spend-event link");

    // 6. Second check (600¢): exhausts the budget.
    let mut check2 = check.clone();
    check2["estimated_cost_cents"] = serde_json::json!(600);
    let (_, v2) = post_uds(&socket, &bearer, "/v1/policy/check", check2).await;
    assert_eq!(v2["decision"], "allowed");
    assert_eq!(v2["consumed_approval"]["remaining_cents"], 0);

    // 7. Third check: budget gone → re-gated.
    let mut check3 = check.clone();
    check3["estimated_cost_cents"] = serde_json::json!(100);
    let (_, v3) = post_uds(&socket, &bearer, "/v1/policy/check", check3).await;
    assert_eq!(v3["decision"], "approval_required");

    // 8. The grant row is terminal with the full audit trail.
    let row: (String, Option<i64>) =
        sqlx::query_as("SELECT status, remaining_cents FROM approvals WHERE id = ?")
            .bind(&approval_id)
            .fetch_one(&d.pool)
            .await
            .unwrap();
    assert_eq!(row.0, "consumed");
    assert_eq!(row.1, Some(0));
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM approval_consumptions WHERE approval_id = ?")
        .bind(&approval_id)
        .fetch_one(&d.pool)
        .await
        .unwrap();
    assert_eq!(n, 2);

    d.shutdown().await;
}

#[tokio::test]
async fn out_of_scope_check_is_not_authorized_by_grant() {
    let d = TestDaemon::start_with(DaemonOpts { caps: vec![approval_cap()], ..Default::default() })
        .await
        .unwrap();
    // Seed a granted anthropic-scoped budget directly (no human loop needed).
    let row = spendwall_audit::approvals::ApprovalRow {
        id: "swa_e2e_scope".into(),
        created_at: chrono::Utc::now(),
        agent_id: "agent-1".into(),
        requested_action: "scoped".into(),
        estimated_cost_cents: 1000,
        justification: None,
        scope_predicate_json: serde_json::to_string(&ScopePredicate {
            agent_id: Some("agent-1".into()),
            provider: Some("anthropic".into()),
            model_glob: Some("claude-*".into()),
            app: None,
            key_id: None,
            tags: Default::default(),
        })
        .unwrap(),
        ttl_seconds: 60,
        expires_at: chrono::Utc::now() + chrono::Duration::seconds(60),
        valid_for_seconds: 600,
    };
    spendwall_audit::approvals::insert_pending(&d.pool, &row).await.unwrap();
    spendwall_audit::approvals::mark_resolved(
        &d.pool,
        "swa_e2e_scope",
        spendwall_audit::approvals::ResolveAction::Granted,
        None,
    )
    .await
    .unwrap();

    // openai/gpt-4o does not match the anthropic/claude-* scope.
    let (_, v) = post_uds(
        d.sdk_socket(),
        d.bearer(),
        "/v1/policy/check",
        serde_json::json!({
            "agent_id": "agent-1", "provider": "openai", "model": "gpt-4o",
            "tags": {}, "estimated_cost_cents": 100
        }),
    )
    .await;
    assert_eq!(v["decision"], "approval_required", "scope must bind");

    d.shutdown().await;
}
