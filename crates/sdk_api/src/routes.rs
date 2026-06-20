use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use spendwall_audit::reconcile_stripe::InvoiceFinalized;
use spendwall_audit::{AuditEvent, AuditEventTx, Outcome, SpendEvent};
use spendwall_auth::{CreateError, DeleteOutcome, KeyHandle, KeyRecord, SessionStore, UserStore};
use spendwall_config::PricingHandle;
use spendwall_core::{AgentId, CapId, PeerInfo, RequestId, Source};
use spendwall_policy::evaluate::SpendRequest;
use spendwall_policy::PolicyEngine;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct SdkApiState {
    pub policy: PolicyEngine,
    pub audit_tx: Arc<AuditEventTx>,
    /// Live, hot-swappable set of virtual keys backing the bearer-authed UDS
    /// surface. Holds both legacy `[bearer] tokens` (anonymous) and `[[key]]`
    /// records with scope/budget/expiry.
    pub bearer: KeyHandle,
    /// Hot-reloadable pricing table backing `/v1/pricing/lookup`.
    pub pricing: PricingHandle,
    /// Stripe webhook signing secret (`whsec_...`). Empty string disables
    /// the webhook handler (returns 503 for every request) — that is the
    /// correct degraded behavior when no secret is configured: NEVER
    /// accept unsigned events.
    pub stripe_secret: String,
    /// Channel sender for typed `InvoiceFinalized` events. The
    /// `StripeReconciler` (in `spendwall-audit`) owns the receiver and
    /// drains it on every reconcile-loop tick.
    pub stripe_tx: tokio::sync::mpsc::Sender<InvoiceFinalized>,
    /// What to do when `policy.evaluate` returns an error inside the
    /// daemon's SDK API handler. `true` = return Allowed with no caps
    /// (default — preserves SDK call success when the policy actor is
    /// transiently broken). `false` = return Blocked with the synthetic
    /// cap_id `__policy_unavailable__`, so SDK clients see a clean
    /// "blocked" decision and don't make the upstream call. Sourced from
    /// `[fail_open] sdk_on_daemon_unavailable`.
    pub fail_open_on_policy_unavailable: bool,
    /// User account store for the bearer-authed UDS management endpoints.
    pub users: UserStore,
    /// Session store for the bearer-authed UDS management endpoints.
    pub sessions: SessionStore,
    /// Minimum password length enforced by `create_user` and `set_password`
    /// before touching the store. Sourced from `cfg.auth.min_password_len`.
    pub min_password_len: usize,
    /// SQLite pool for approval persistence (the audit DB).
    pub pool: spendwall_audit::AuditPool,
    /// Panel event broadcaster — the approval engine emits ApprovalCreated/Resolved.
    pub events: spendwall_panel::PanelEventSender,
    /// Alert dispatcher — the approvals route fires ApprovalRequested out-of-band.
    pub alerts: std::sync::Arc<spendwall_alerts::AlertDispatcher>,
    /// Spend-anomaly detector — advisory only. Shares the same in-memory
    /// baseline cache the proxy and background tick use; the policy_check
    /// advisory field (T72) reads it. Present even when disabled.
    pub anomaly: std::sync::Arc<spendwall_anomaly::AnomalyDetector>,
    /// Request/token rate limiter (RPM/TPM), shared with the proxy surface.
    /// Checked in `/v1/policy/check` before policy evaluation; an empty rule
    /// set is a no-op, so this is always present.
    pub rate_limiter: std::sync::Arc<spendwall_policy::RateLimiter>,
}

#[derive(Debug, Deserialize)]
pub struct PolicyCheckRequest {
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub tags: HashMap<String, String>,
    pub estimated_cost_cents: i64,
    /// Estimated input tokens for the call. Optional (defaults to 0) so older
    /// SDK clients that don't send it still authenticate and get RPM
    /// enforcement; TPM rules only bind meaningfully when the client supplies
    /// token estimates. Additive — does not change the existing wire shape.
    #[serde(default)]
    pub estimated_input_tokens: u64,
    /// Estimated output tokens for the call. Same back-compat semantics as
    /// `estimated_input_tokens`.
    #[serde(default)]
    pub estimated_output_tokens: u64,
}

/// The grant drawn to authorize this check (consume-later enforcement).
#[derive(Debug, Serialize)]
pub struct ConsumedApproval {
    pub approval_id: String,
    pub consumption_id: String,
    pub amount_cents: i64,
    pub remaining_cents: i64,
}

/// Advisory spend-anomaly metadata on an allowed policy check. Field names are
/// snake_case to mirror the wire format, consistent with `consumed_approval`.
#[derive(Debug, Serialize, Clone)]
pub struct AnomalyAdvisory {
    pub kind: String, // "cost_outlier"
    pub z_score: f64,
    pub observed_cents: i64,
}

#[derive(Debug, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyCheckResponse {
    Allowed {
        alert_caps: Vec<String>,
        // Caps whose running window just crossed the 80% "approaching"
        // threshold *because of this request*. Distinct from `alert_caps`
        // (which fires at 100%): approaching is an early-warning signal.
        // Empty list is omitted from the wire so older SDK clients that
        // don't know about this field see exactly the old shape.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approaching_caps: Vec<String>,
        /// Present iff a pre-approval grant was consumed to flip an
        /// `approval_required` decision to `allowed`. Absent on the wire
        /// otherwise — old clients see exactly the old shape.
        #[serde(skip_serializing_if = "Option::is_none")]
        consumed_approval: Option<ConsumedApproval>,
        /// Advisory spend-anomaly metadata for the inline cost-outlier check.
        /// Present iff the estimate is flagged a high outlier vs. the agent's
        /// baseline. Advisory only — never alters the decision. Omitted from
        /// the wire otherwise so old clients see exactly the old shape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anomaly: Option<AnomalyAdvisory>,
    },
    Blocked {
        cap_id: String,
        projected_cents: i64,
        limit_cents: i64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approaching_caps: Vec<String>,
    },
    ApprovalRequired {
        approval_caps: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approaching_caps: Vec<String>,
    },
    /// Refused by a request/token rate-limit rule (RPM/TPM), independent of the
    /// spend-caps engine. Additive variant — older clients that don't model it
    /// fall through their `else` branch and see `decision: "rate_limited"`. The
    /// `cap_id`/`code` mirror the proxy 429 so both surfaces speak the same
    /// machine-readable refusal vocabulary.
    RateLimited {
        /// The id of the `[[ratelimit]]` rule that tripped, echoed under
        /// `cap_id` so consumers that already key on the Blocked `cap_id` field
        /// can attribute the refusal uniformly.
        cap_id: String,
        /// Stable machine code: always `"rate_limited"`.
        code: String,
        /// Which limit tripped: `"requests"` or `"tokens"`.
        which: String,
        /// Best-effort seconds until the client may retry.
        retry_after_secs: u64,
    },
}

pub fn build_router(state: SdkApiState) -> Router {
    Router::new()
        .route("/v1/policy/check", post(policy_check))
        .route("/v1/policy/snapshot", get(policy_snapshot))
        .route("/v1/policy/forecast", get(policy_forecast))
        .route("/v1/pricing/lookup", get(pricing_lookup))
        .route("/v1/spend/observe", post(spend_observe))
        .route("/v1/approvals", post(create_approval))
        // Stripe webhooks (HMAC-SHA256 signed). NOTE: M1 keeps this on the
        // existing UDS — Stripe POSTs over the public internet in
        // production and will need a reverse proxy in front of the UDS;
        // exposing the daemon directly to the public internet is deferred
        // until a control-plane TCP listener ships in a follow-up phase.
        .route("/v1/webhooks/stripe", post(crate::webhooks_stripe::handle_stripe_webhook))
        .route("/v1/about", get(about))
        .route("/v1/health", get(health))
        // Bearer-authed user/session management (spec §5 / M2 auth).
        .route("/v1/users", get(list_users).post(create_user))
        .route("/v1/users/{username}", axum::routing::delete(delete_user))
        .route("/v1/users/{username}/password", post(set_password))
        .route("/v1/sessions", get(list_sessions))
        .route("/v1/sessions/{id}", axum::routing::delete(revoke_session))
        .with_state(state)
}

/// Returns `Some(401-response)` if the request is unauthenticated, `None` if
/// it should proceed. Returning `Option` (rather than `Result`) avoids a
/// `result_large_err` clippy lint — `Response` is ~128 bytes, larger than the
/// recommended `Err` payload size.
fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "unauthorized").into_response()
}

/// Resolve the presented `Authorization: Bearer <token>` to its virtual key, or
/// `None` when no valid key authenticates the request. A clone of the matched
/// [`KeyRecord`] is returned so callers (e.g. `policy_check`) can read its
/// scope/id after the `ArcSwap` guard drops.
fn resolve_key(headers: &HeaderMap, store: &KeyHandle) -> Option<KeyRecord> {
    let h = headers.get("authorization").and_then(|v| v.to_str().ok());
    store.load().resolve_key(h, chrono::Utc::now()).cloned()
}

/// Authn-only check for routes that don't need the key's identity: returns
/// `Some(401)` when no valid key authenticates the request, else `None`.
fn auth_check(headers: &HeaderMap, store: &KeyHandle) -> Option<Response> {
    resolve_key(headers, store).is_none().then(unauthorized)
}

async fn policy_check(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    peer: Option<Extension<Arc<PeerInfo>>>,
    Json(req): Json<PolicyCheckRequest>,
) -> Response {
    let key = match resolve_key(&headers, &s.bearer) {
        Some(k) => k,
        None => return unauthorized(),
    };
    let agent_id = match AgentId::parse(&req.agent_id) {
        Ok(a) => a,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid agent_id").into_response(),
    };
    let sr = SpendRequest {
        agent_id,
        provider: req.provider,
        model: req.model,
        tags: req.tags,
        estimated_cost_cents: req.estimated_cost_cents,
        // App label feeds ScopeAxes::app so per-app caps can match. `None`
        // when capture failed — fail-closed: a cap with `app = "X"` won't
        // bind to an anonymous request.
        app: peer.as_ref().and_then(|Extension(p)| p.app_label.clone()),
        // Attribute the spend to the virtual key (anonymous/legacy → None) so
        // per-key caps (VK3) bind and the audit row records the key.
        key_id: key.key_id().map(str::to_string),
        // Tier 2 team-aware enforcement: resolve the request's team from the
        // SAME source ingest uses on the SDK/UDS path — the authenticating
        // key's `team_id` (see `spend_observe`, which stamps `key.team_id`
        // onto `SpendEvent.team_id`). So a team-scoped cap enforces against,
        // and the resulting spend_event is attributed to, the identical team.
        // `None` (anonymous/legacy key or unteamed key) matches only global caps.
        team_id: key.team_id,
    };
    // Captured before `sr` moves into evaluate — needed if a grant draw runs
    // and for the key allow-list check below.
    let axes = sr.axes();

    // Enforce the key's allow-list: a scoped key may only spend within its
    // ScopePredicate (e.g. provider/model). A request outside it is denied with
    // the `__key_scope_denied__` sentinel cap (mirrors `__policy_unavailable__`),
    // so the SDK sees a clean Blocked decision and skips the upstream call.
    if !key.scope.matches(&axes) {
        return Json(PolicyCheckResponse::Blocked {
            cap_id: "__key_scope_denied__".into(),
            projected_cents: req.estimated_cost_cents,
            limit_cents: 0,
            approaching_caps: vec![],
        })
        .into_response();
    }

    // Rate-limit gate (RPM/TPM). Checked after the key allow-list (so `axes`
    // carries the resolved key_id/app for per-key/per-app rules) and BEFORE
    // policy evaluation, so a rate-limited check never mutates cap counters.
    // Token estimates are caller-supplied (0 by default); RPM always applies.
    if let spendwall_policy::RateLimitDecision::Denied { id, which, retry_after_secs } = s.rate_limiter.check(
        &axes,
        req.estimated_input_tokens,
        req.estimated_output_tokens,
        std::time::Instant::now(),
    ) {
        return Json(PolicyCheckResponse::RateLimited {
            cap_id: id,
            code: "rate_limited".into(),
            which: which.as_str().to_string(),
            retry_after_secs,
        })
        .into_response();
    }
    let estimated = sr.estimated_cost_cents;
    let decision = match s.policy.evaluate(sr).await {
        Ok(d) => d,
        Err(_) => {
            if s.fail_open_on_policy_unavailable {
                // Fail-open (default): policy unavailable → allow with no alerts.
                return Json(PolicyCheckResponse::Allowed {
                    alert_caps: vec![],
                    approaching_caps: vec![],
                    consumed_approval: None,
                    // Policy engine is down — no baseline check runs here, and
                    // `anomaly_adv` is not yet in scope (this return precedes
                    // its computation). Advisory is simply absent.
                    anomaly: None,
                })
                .into_response();
            }
            // Fail-closed: synthesize a Blocked decision. The cap_id
            // `__policy_unavailable__` is a sentinel — operators can grep
            // audit rows for this string to find requests that were denied
            // because the policy engine was down (vs denied by a real cap).
            // limit_cents=0 because there's no real cap involved; the
            // projected_cents echo the request size so the operator at
            // least sees how much spend was blocked.
            return Json(PolicyCheckResponse::Blocked {
                cap_id: "__policy_unavailable__".into(),
                projected_cents: req.estimated_cost_cents,
                limit_cents: 0,
                approaching_caps: vec![],
            })
            .into_response();
        }
    };
    // Advisory spend-anomaly check (T72). Read-only, inline, never alters the
    // decision. Placed AFTER the fail-open early return (no detection when the
    // policy engine is down — that return uses `anomaly: None`) and BEFORE the
    // `match decision` so `anomaly_adv` is in scope for both the main and
    // consumed-grant Allowed arms. `req.agent_id` survives `sr`'s construction:
    // `AgentId::parse` only borrowed it and `sr` moved `provider`/`model`/`tags`.
    let agent_id_str = req.agent_id.clone();
    let anomaly_adv = s.anomaly.check_event(&agent_id_str, estimated).map(|det| {
        if s.anomaly.should_alert(
            &agent_id_str,
            spendwall_anomaly::AnomalyKind::EventCost,
            chrono::Utc::now().timestamp_millis(),
        ) {
            let alert = spendwall_alerts::Alert {
                ts: chrono::Utc::now(),
                kind: spendwall_alerts::AlertKind::SpendAnomaly,
                severity: det.severity,
                payload: serde_json::json!({
                    "agent_id": agent_id_str,
                    "message": det.message,
                    "kind": "event_cost",
                    "z_score": det.z_score,
                    "observed_cents": det.observed_cents,
                }),
            };
            let alerts = s.alerts.clone();
            tokio::spawn(async move {
                alerts.dispatch(&alert).await;
            });
        }
        AnomalyAdvisory {
            kind: "cost_outlier".into(),
            z_score: det.z_score,
            observed_cents: det.observed_cents,
        }
    });
    use spendwall_core::PolicyDecision::*;
    let stringify = |caps: Vec<spendwall_core::CapId>| -> Vec<String> {
        caps.into_iter().map(|c| c.to_string()).collect()
    };
    let resp = match decision {
        Allowed { alert_caps, approaching_caps } => PolicyCheckResponse::Allowed {
            alert_caps: stringify(alert_caps),
            approaching_caps: stringify(approaching_caps),
            consumed_approval: None,
            anomaly: anomaly_adv.clone(),
        },
        Blocked { cap_id, projected_cents, limit_cents, approaching_caps, .. } => {
            PolicyCheckResponse::Blocked {
                cap_id: cap_id.to_string(),
                projected_cents,
                limit_cents,
                approaching_caps: stringify(approaching_caps),
            }
        }
        ApprovalRequired { approval_caps, alert_caps, approaching_caps } => {
            let consumed = match spendwall_approvals::try_consume(
                &s.pool,
                &s.events,
                &axes,
                estimated,
                None, // event id unknown until observe; linked via consumption_id
                spendwall_approvals::ConsumptionSource::SdkCheck,
            )
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("try_consume: {e}");
                    None
                }
            };
            match consumed {
                Some(c) => PolicyCheckResponse::Allowed {
                    alert_caps: stringify(alert_caps),
                    approaching_caps: stringify(approaching_caps),
                    consumed_approval: Some(ConsumedApproval {
                        approval_id: c.approval_id,
                        consumption_id: c.consumption_id,
                        amount_cents: c.amount_cents,
                        remaining_cents: c.remaining_cents,
                    }),
                    anomaly: anomaly_adv.clone(),
                },
                None => PolicyCheckResponse::ApprovalRequired {
                    approval_caps: stringify(approval_caps),
                    approaching_caps: stringify(approaching_caps),
                },
            }
        }
    };
    Json(resp).into_response()
}

#[derive(Debug, Deserialize)]
pub struct SpendObserveRequest {
    pub agent_id: String,
    pub provider: String,
    pub model: Option<String>,
    pub source: Source,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub estimated_cost_cents: i64,
    #[serde(default)]
    pub actual_cost_cents: Option<i64>,
    pub decision: String,
    #[serde(default)]
    pub binding_caps: Vec<String>,
    #[serde(default)]
    pub tags: HashMap<String, String>,
    pub request_id: Option<String>,
    pub upstream_status: Option<i32>,
    pub duration_ms: Option<i64>,
    pub outcome: Outcome,
    #[serde(default)]
    pub consumption_id: Option<String>,
}

async fn spend_observe(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    peer: Option<Extension<Arc<PeerInfo>>>,
    Json(req): Json<SpendObserveRequest>,
) -> Response {
    // Resolve the key (not just authn) so we can stamp its team scope onto the
    // spend row at ingest (Tier 2 §5.3 step 1): the SDK/UDS path knows the key,
    // so the team is the key's `team_id`. None → unassigned (admin-only), filled
    // by the writer from agent_assignments only if the proxy path applies (it
    // does not here). Fail closed.
    let key = match resolve_key(&headers, &s.bearer) {
        Some(k) => k,
        None => return unauthorized(),
    };
    let team_id = key.team_id;
    let agent_id = match AgentId::parse(&req.agent_id) {
        Ok(a) => a,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid agent_id").into_response(),
    };
    let request_id = match req.request_id.as_deref().map(RequestId::parse) {
        Some(Ok(rid)) => rid,
        Some(Err(_)) => return (StatusCode::BAD_REQUEST, "invalid request_id").into_response(),
        None => RequestId::new(),
    };
    let binding_caps: Result<Vec<CapId>, _> = req.binding_caps.iter().map(|c| CapId::parse(c)).collect();
    let binding_caps = match binding_caps {
        Ok(v) => v,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid cap_id").into_response(),
    };
    let consumption_id = req.consumption_id.clone();
    let request_id_str = request_id.as_str().to_string();
    let ev = AuditEvent {
        spend: SpendEvent {
            request_id,
            ts: chrono::Utc::now(),
            agent_id,
            provider: req.provider,
            model: req.model,
            source: req.source,
            input_tokens: req.input_tokens,
            output_tokens: req.output_tokens,
            estimated_cost_cents: req.estimated_cost_cents,
            actual_cost_cents: req.actual_cost_cents,
            // The SDK observe path reports post-hoc usage metadata; it carries
            // no streaming first-token timing, so TTFT is None here.
            ttft_ms: None,
            // Tier 2 §5.3: attribute the row to the authenticating key's team.
            team_id,
            tags: req.tags,
        },
        decision_str: req.decision,
        binding_caps,
        upstream_status: req.upstream_status,
        duration_ms: req.duration_ms,
        outcome: req.outcome,
        // Captured at UDS accept; clones the Arc'd PeerInfo into the
        // event so the audit writer can persist it. `None` when capture
        // failed (kernel returned error) — distinct from "non-UDS path"
        // since spend_observe only ever serves UDS requests.
        peer: peer.map(|Extension(p)| (*p).clone()),
    };
    // Fire-and-forget — try_send so a full mailbox doesn't block the SDK call.
    let _ = s.audit_tx.try_send(ev);
    // Best-effort backfill of the consumption→event link (SDK check path
    // consumed before an event id existed). Unknown/stale ids are logged,
    // never failed — the spend event itself is already queued.
    if let Some(cid) = consumption_id {
        match spendwall_audit::approvals::link_consumption_event(&s.pool, &cid, &request_id_str).await {
            Ok(0) => tracing::warn!(consumption_id = %cid, "no unlinked consumption to backfill"),
            Ok(_) => {}
            Err(e) => tracing::warn!("link_consumption_event: {e}"),
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Debug, serde::Deserialize)]
pub struct CreateApprovalRequest {
    pub agent_id: String,
    pub requested_action: String,
    pub estimated_cost_cents: i64,
    #[serde(default)]
    pub justification: Option<String>,
    #[serde(default = "default_approval_ttl_seconds")]
    pub ttl_seconds: u64,
    #[serde(default)]
    pub provider: Option<String>,
    /// Model glob (e.g. "claude-*"); omitted = any model.
    #[serde(default)]
    pub model: Option<String>,
    /// Consume-by window armed at grant time (seconds). 1..=86400.
    #[serde(default = "default_valid_for_seconds")]
    pub valid_for_seconds: u64,
}

fn default_approval_ttl_seconds() -> u64 {
    300
}

fn default_valid_for_seconds() -> u64 {
    3600
}

#[derive(Debug, serde::Serialize)]
pub struct CreateApprovalResponse {
    pub decision: String,
    pub approval_id: String,
}

/// POST /v1/approvals — create a pending approval and BLOCK until a human
/// resolves it in the panel or the TTL elapses. Server-side long-poll.
async fn create_approval(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    Json(req): Json<CreateApprovalRequest>,
) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    let agent_id = match AgentId::parse(&req.agent_id) {
        Ok(a) => a,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid agent_id").into_response(),
    };
    if req.estimated_cost_cents < 0 {
        return (StatusCode::BAD_REQUEST, "estimated_cost_cents must be >= 0").into_response();
    }
    if !(1..=86_400).contains(&req.valid_for_seconds) {
        return (StatusCode::BAD_REQUEST, "valid_for_seconds must be 1..=86400").into_response();
    }

    // Notify a human out-of-band (non-blocking). The panel WS ApprovalCreated
    // event is emitted by the engine itself; this is the Slack side.
    {
        let alerts = s.alerts.clone();
        let alert = spendwall_alerts::Alert {
            ts: chrono::Utc::now(),
            kind: spendwall_alerts::AlertKind::ApprovalRequested,
            severity: spendwall_alerts::Severity::Warning,
            payload: serde_json::json!({
                "agent_id": agent_id.to_string(),
                "message": format!("pre-approval requested: {}", req.requested_action),
            }),
        };
        tokio::spawn(async move {
            alerts.dispatch(&alert).await;
        });
    }

    // Build the stored predicate server-side: the agent is ALWAYS pinned to
    // the request's agent (never a caller-supplied scope axis); provider/model
    // come from the args, the rest stays unconstrained.
    let scope_json = serde_json::to_string(&spendwall_core::ScopePredicate {
        agent_id: Some(agent_id.to_string()),
        provider: req.provider.clone(),
        model_glob: req.model.clone(),
        app: None,
        key_id: None,
        tags: Default::default(),
    })
    .unwrap_or_else(|_| "{}".into());
    // Clamp the caller-supplied TTL so one request can't pin a held task for an
    // unreasonable span. The proxy path uses a server-fixed TTL; this route
    // trusts a local caller but still bounds it. 1h is generous for a
    // human-in-the-loop approval.
    let ttl = std::time::Duration::from_secs(req.ttl_seconds.min(3600));

    match spendwall_approvals::create_and_wait(
        &s.pool,
        &agent_id,
        &req.requested_action,
        req.estimated_cost_cents,
        req.justification.clone(),
        scope_json,
        ttl,
        req.valid_for_seconds as i64,
        &s.events,
    )
    .await
    {
        Ok((approval_id, outcome)) => {
            let decision = match outcome {
                spendwall_approvals::HoldOutcome::Granted => "granted",
                spendwall_approvals::HoldOutcome::Denied => "denied",
                spendwall_approvals::HoldOutcome::Timeout => "timeout",
            };
            (StatusCode::OK, Json(CreateApprovalResponse { decision: decision.into(), approval_id }))
                .into_response()
        }
        Err(e) => {
            tracing::error!("create_approval: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "approval flow error").into_response()
        }
    }
}

/// `/v1/policy/snapshot` returns the current cap configuration plus the
/// running window totals. Read-only; backs the MCP `get_remaining_budget`
/// tool. Bearer-authed like the other SDK routes.
async fn policy_snapshot(State(s): State<SdkApiState>, headers: HeaderMap) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    match s.policy.snapshot().await {
        Ok(snap) => Json(snap).into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error":"policy_unavailable"})))
            .into_response(),
    }
}

/// `GET /v1/policy/forecast` — per-cap spend forecast (trailing run-rate +
/// time-to-breach), one row per snapshot cap, in snapshot order. Computed in the
/// daemon from the policy snapshot so the MCP subprocess can proxy it without
/// linking the policy engine. Mirrors `policy_snapshot`'s auth + fail behavior.
async fn policy_forecast(State(s): State<SdkApiState>, headers: HeaderMap) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    match s.policy.snapshot().await {
        Ok(snap) => {
            let rows: Vec<spendwall_policy::CapForecast> = snap
                .caps
                .iter()
                .map(|c| {
                    // Calendar-aware: for a calendar cap, at_risk uses time-to-reset
                    // (Some(secs)); rolling caps pass None → identical to forecast_cap.
                    spendwall_policy::forecast_cap_calendar(
                        &c.id,
                        &c.period,
                        c.limit_cents,
                        c.used_cents,
                        c.remaining_cents,
                        c.secs_until_reset,
                    )
                })
                .collect();
            Json(serde_json::json!({ "rows": rows })).into_response()
        }
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error":"policy_unavailable"})))
            .into_response(),
    }
}

/// `/v1/pricing/lookup?provider=...&model=...` returns the per-1M token
/// pricing for a given (provider, model) pair, or 404 if unknown. Backs the
/// MCP `estimate_cost` tool's pre-flight cost calculation.
async fn pricing_lookup(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    let provider = q.get("provider").map(String::as_str).unwrap_or_default();
    let model = q.get("model").map(String::as_str).unwrap_or_default();
    if provider.is_empty() || model.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error":"missing_provider_or_model"})))
            .into_response();
    }
    let pricing = s.pricing.snapshot();
    match pricing.lookup(provider, model) {
        Some(p) => Json(serde_json::json!({
            "provider": p.provider,
            "model": p.name,
            "input_cents_per_1m": p.input_cents_per_1m,
            "output_cents_per_1m": p.output_cents_per_1m,
        }))
        .into_response(),
        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"unknown_model"}))).into_response(),
    }
}

/// `/v1/about` is intentionally unauthenticated — SDKs need to negotiate
/// daemon compatibility before they have a token.
async fn about() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "daemon_version": env!("CARGO_PKG_VERSION"),
        "api_versions_supported": ["v1"],
        "deprecation": null,
    }))
}

// ---- User/session management endpoints (bearer-authed, spec §5) ------------

#[derive(Deserialize)]
struct UserBody {
    username: String,
    password: String,
    /// Optional global RBAC role. Omitted ⇒ `admin` (back-compat: pre-Tier-2
    /// every UDS-created user was a full admin). An unknown string fails closed
    /// to `viewer` via `Role::parse` (least privilege).
    #[serde(default)]
    role: Option<String>,
}

#[derive(Deserialize)]
struct PasswordBody {
    password: String,
}

async fn create_user(State(s): State<SdkApiState>, headers: HeaderMap, Json(b): Json<UserBody>) -> Response {
    // This UDS surface authenticates by bearer/virtual key (`auth_check`), not a
    // session cookie, so there is NO human identity here and no
    // `ResolvedSessionUser`/role to gate against — possession of a valid UDS key
    // is the authorization. The role of the user being CREATED is now caller-
    // controlled via the optional `role` body field (see below).
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    if b.password.chars().count() < s.min_password_len {
        return (StatusCode::BAD_REQUEST, format!("password must be >= {} chars", s.min_password_len))
            .into_response();
    }
    // Resolve the requested role. Omitted ⇒ `admin` to preserve the pre-RBAC
    // "every user is a full admin" posture for this bearer-gated path (back-
    // compat). A supplied string round-trips through `Role::parse`, which fails
    // closed to `viewer` on an unknown value (least privilege).
    let role = b.role.as_deref().map(spendwall_auth::Role::parse).unwrap_or(spendwall_auth::Role::Admin);
    match s.users.create(&b.username, &b.password, role).await {
        Ok(u) => (StatusCode::CREATED, Json(serde_json::json!({"id": u.id, "username": u.username})))
            .into_response(),
        Err(CreateError::DuplicateUsername) => {
            (StatusCode::CONFLICT, "username already exists").into_response()
        }
        Err(CreateError::Other(e)) => {
            (StatusCode::INTERNAL_SERVER_ERROR, format!("create failed: {e}")).into_response()
        }
    }
}

async fn list_users(State(s): State<SdkApiState>, headers: HeaderMap) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    match s.users.list().await {
        Ok(us) => Json(
            us.into_iter()
                .map(|u| serde_json::json!({"username": u.username, "created_at": u.created_at.to_rfc3339()}))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")).into_response(),
    }
}

async fn delete_user(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    axum::extract::Path(username): axum::extract::Path<String>,
) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    match s.users.delete_checked(&username).await {
        Ok(DeleteOutcome::Deleted) => StatusCode::NO_CONTENT.into_response(),
        Ok(DeleteOutcome::NotFound) => (StatusCode::NOT_FOUND, "no such user").into_response(),
        Ok(DeleteOutcome::WouldOrphanLastUser) => {
            (StatusCode::CONFLICT, "refusing to delete the last user").into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")).into_response(),
    }
}

async fn set_password(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    axum::extract::Path(username): axum::extract::Path<String>,
    Json(b): Json<PasswordBody>,
) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    if b.password.chars().count() < s.min_password_len {
        return (StatusCode::BAD_REQUEST, format!("password must be >= {} chars", s.min_password_len))
            .into_response();
    }
    match s.users.set_password(&username, &b.password).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, "no such user").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")).into_response(),
    }
}

async fn list_sessions(State(s): State<SdkApiState>, headers: HeaderMap) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    match s.sessions.list().await {
        Ok(ss) => Json(
            ss.into_iter()
                .map(|x| {
                    serde_json::json!({
                        "id": x.id,
                        "username": x.username,
                        "created_at": x.created_at.to_rfc3339(),
                        "expires_at": x.expires_at.to_rfc3339(),
                    })
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")).into_response(),
    }
}

async fn revoke_session(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    if let Some(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    match s.sessions.delete(&id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, "no such session").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")).into_response(),
    }
}

// ---- End of user/session management endpoints ------------------------------

/// `/v1/health` — operator-facing status probe. Reports whether the
/// daemon's in-process actors are reachable and whether the daemon is
/// configured to fail-open or fail-closed. Designed for curl + simple
/// monitoring (Prometheus blackbox exporter, uptime checkers).
///
/// HTTP status follows the policy-engine probe:
/// - 200 OK with `policy_engine: "ok"` when the engine answers a no-op
///   evaluate within a tight timeout.
/// - 503 Service Unavailable with `policy_engine: "unavailable"` when
///   the engine mailbox is closed or doesn't respond in time.
///
/// Unauthenticated for the same reason `/v1/about` is — operators must
/// be able to probe a daemon before they have a token (e.g., during a
/// fresh install where token rotation is incomplete). The response
/// reveals only fail-open posture and engine liveness, not data.
async fn health(State(s): State<SdkApiState>) -> Response {
    // Probe the policy engine with a synthetic no-cost request. The
    // engine's `evaluate` returns Err(MailboxClosed) when the actor task
    // is gone — that's the failure mode we're trying to surface. A
    // 200ms timeout protects the probe from hanging if the actor is
    // slow but not yet dead.
    let probe = SpendRequest {
        agent_id: AgentId::parse("__healthcheck__").unwrap_or_else(|_| {
            // unreachable: the literal is a fixed valid ID, but if the
            // ID validation rules ever tighten we degrade to "any agent"
            AgentId::parse("a").unwrap()
        }),
        provider: "__healthcheck__".into(),
        model: "__healthcheck__".into(),
        tags: HashMap::new(),
        estimated_cost_cents: 0,
        app: None,
        key_id: None,
        // Liveness no-op: zero cost, never binds a cap; team is irrelevant.
        team_id: None,
    };
    let policy_status =
        match tokio::time::timeout(std::time::Duration::from_millis(200), s.policy.evaluate(probe)).await {
            Ok(Ok(_)) => "ok",
            Ok(Err(_)) => "unavailable",
            Err(_) => "timeout",
        };
    let http_status = if policy_status == "ok" { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (
        http_status,
        Json(serde_json::json!({
            "daemon_version": env!("CARGO_PKG_VERSION"),
            "policy_engine": policy_status,
            "fail_open_on_policy_unavailable": s.fail_open_on_policy_unavailable,
        })),
    )
        .into_response()
}
