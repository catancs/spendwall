use crate::alert_emit::fire_alert;
use crate::body::extract_model_from_anthropic;
use crate::header::{extract_spendwall_metadata, strip_spendwall_headers};
use crate::responses::{blocked_402, rate_limited_429};
use crate::server::ProxyState;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use spendwall_approvals::{
    consume_inline_grant, create_and_wait, try_consume, ConsumptionSource, HoldOutcome,
};
use spendwall_core::{
    AgentId, AuditEvent, CapId, Outcome, PolicyDecision, RequestId, ScopeAxes, ScopePredicate, Source,
    SpendEvent,
};
use spendwall_panel::PanelEvent;
use spendwall_policy::evaluate::SpendRequest;

pub async fn handle_messages(State(s): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    serve(&s, "anthropic", headers, body, "/v1/messages").await
}

/// Where a blocked caller is pointed to review/appeal a cap. The old value
/// (`http://localhost/appeal/{cap_id}`) 404'd — there is no `/appeal/` route.
/// The panel dashboard (default loopback address) is where caps are actually
/// managed; the SPA serves any path so this link is reachable, and the cap id
/// is carried as a fragment so the response still names the offending cap.
/// (`ProxyState` carries no panel host/port, so the default panel address is
/// used; a non-default panel port still lands on the dashboard host.)
fn appeal_url(cap_id: &CapId) -> String {
    format!("http://127.0.0.1:4747/#caps/{cap_id}")
}

pub(crate) async fn serve(
    s: &ProxyState,
    provider: &str,
    mut headers: HeaderMap,
    body: Bytes,
    upstream_path: &str,
) -> Response {
    let started_total = std::time::Instant::now();
    let preview = if provider == "anthropic" {
        extract_model_from_anthropic(&body)
    } else {
        crate::body::extract_model_from_openai(&body)
    };
    let preview = match preview {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("{e}")).into_response(),
    };

    let meta = extract_spendwall_metadata(&headers);
    let agent_id_str = meta.agent_id.clone().unwrap_or_else(|| "anonymous".into());
    let agent_id = match AgentId::parse(&agent_id_str) {
        Ok(a) => a,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid Spendwall-Agent").into_response(),
    };

    // --- Gateway routing (spec §5) -----------------------------------------
    //
    // Order is: kill-switch → cache → policy → failover. The kill-switch is
    // checked BEFORE the cache so an operator's engaged emergency stop halts
    // ALL egress for this agent, including what would otherwise be a free
    // cache hit (conservative: "engaged kill switch ⇒ never serve from
    // cache").
    //
    // Kill-switch ordering — OPTION A (explicit pre-cache guard). The
    // `KillSwitchMap` exposes a per-agent `CancellationToken` that is
    // independently inspectable via `is_cancelled()` (it does NOT live behind
    // `policy.evaluate`), so we add an explicit guard here. This guarantees
    // the spec's invariant without relying on policy ordering. The existing
    // `tokio::select!` on `token.cancelled()` around the upstream send is kept
    // verbatim below to also catch a kill that fires mid-flight.
    let kill_token = s.kill_switch.token_for(&agent_id);
    if kill_token.is_cancelled() {
        // Engaged before we even routed — block everything (incl. cache).
        let elapsed_ms = elapsed_ms_i64(started_total);
        let ev = AuditEvent {
            spend: SpendEvent {
                request_id: RequestId::new(),
                ts: chrono::Utc::now(),
                agent_id: agent_id.clone(),
                provider: provider.to_string(),
                model: Some(preview.model.clone()),
                source: Source::Proxy,
                input_tokens: None,
                output_tokens: None,
                estimated_cost_cents: 0,
                actual_cost_cents: None,
                ttft_ms: None,
                tags: meta.tags.clone(),
                team_id: None,
            },
            decision_str: "kill_switched".into(),
            binding_caps: Vec::new(),
            upstream_status: None,
            duration_ms: Some(elapsed_ms),
            outcome: Outcome::ClientCancelled,
            peer: None,
        };
        let _ = s.audit_tx.try_send(ev);
        return (StatusCode::from_u16(499).unwrap(), "kill switch fired").into_response();
    }

    // Route the request. `Route::Default` is the inert default (no rule
    // matched) and MUST behave byte-identically to the legacy single-upstream
    // path. `CacheHit` and the empty-`Forward` 503 are handled inline here
    // because they short-circuit before policy/cost. Non-empty `Forward`
    // targets are carried to the forward site below.
    let route = {
        let desc = spendwall_gateway::RequestDesc {
            wire: provider,
            model: &preview.model,
            agent: meta.agent_id.as_deref(),
            tags: &meta.tags,
            path: upstream_path,
            streaming: preview.stream,
        };
        s.gateway.route(&desc, &body).await
    };

    // Forward targets resolved by the gateway. `None` ⇒ `Route::Default`
    // (legacy single-upstream path). `Some(targets)` ⇒ failover loop over
    // these ordered members. `Route::CacheHit` / empty-`Forward` return early.
    let gateway_targets: Option<Vec<spendwall_gateway::Target>> = match route {
        spendwall_gateway::Route::CacheHit(cached) => {
            // Zero-spend cache hit: serve directly, WITHOUT policy.evaluate
            // (a cache hit incurs no provider spend, so charging a cap would
            // be wrong) and WITHOUT touching the upstream. Emit a content-free
            // audit row mirroring the buffered emission shape but with
            // estimated/actual cost 0 and a low-cardinality `cache_hit=true`
            // tag. No body is logged (the audit surface is content-free; the
            // cached bytes never reach SpendEvent).
            let mut tags = meta.tags.clone();
            tags.insert("cache_hit".to_string(), "true".to_string());
            let elapsed_ms = elapsed_ms_i64(started_total);
            let ev = AuditEvent {
                spend: SpendEvent {
                    request_id: RequestId::new(),
                    ts: chrono::Utc::now(),
                    agent_id: agent_id.clone(),
                    provider: provider.to_string(),
                    model: Some(preview.model.clone()),
                    source: Source::Proxy,
                    input_tokens: None,
                    output_tokens: None,
                    estimated_cost_cents: 0,
                    actual_cost_cents: Some(0),
                    ttft_ms: None,
                    tags,
                    team_id: None,
                },
                decision_str: "cache_hit".into(),
                binding_caps: Vec::new(),
                upstream_status: Some(cached.status as i32),
                duration_ms: Some(elapsed_ms),
                outcome: Outcome::Success,
                peer: None,
            };
            let _ = s.audit_tx.try_send(ev);
            s.events.send(PanelEvent::SpendObserved { agent_id: agent_id.to_string(), cost_cents: 0 });
            return cached_response_to_axum(cached);
        }
        spendwall_gateway::Route::Forward(targets) if targets.is_empty() => {
            // A rule matched but every member is circuit-open / exhausted →
            // 503 + the existing "upstream unreachable" audit (no policy call;
            // there is no upstream to bill against).
            crate::audit_emit::emit_unreachable_audit(
                &s.audit_tx,
                &agent_id,
                provider,
                Some(preview.model.clone()),
                0,
                meta.tags.clone(),
                started_total.elapsed(),
            )
            .await;
            return crate::responses::service_unavailable_503().into_response();
        }
        spendwall_gateway::Route::Forward(targets) => Some(targets),
        spendwall_gateway::Route::Default => None,
    };

    // Pre-flight cost estimate — provider-aware tokenizer call.
    let pricing = s.pricing.snapshot();
    let estimated_input = if provider == "anthropic" {
        crate::body::estimate_input_tokens_anthropic(&s.anthropic_count_cfg, &body).await
    } else {
        let text = crate::body::extract_openai_text(&body);
        crate::body::estimate_input_tokens_openai(&s.tokenizer, &preview.model, &text)
    };
    let provider_default_output: i64 = if provider == "anthropic" { 1024 } else { 512 };
    let estimated_cents = pricing
        .lookup(provider, &preview.model)
        .map(|p| p.estimate_cents(estimated_input, provider_default_output))
        .unwrap_or(0);

    // Rate-limit gate (RPM/TPM). Independent of the spend-caps engine and
    // checked BEFORE policy evaluation so a rate-limited request never mutates
    // cap counters or reaches upstream. Proxy traffic carries no virtual key /
    // app label, so those axes are `None` (matching the SpendRequest below); a
    // rule scoped to `key_id`/`app` simply won't bind to proxy traffic. Tokens
    // counted = estimated input + the provider default output estimate.
    {
        let rl_axes = ScopeAxes {
            agent_id: agent_id.to_string(),
            provider: provider.to_string(),
            model: preview.model.clone(),
            app: None,
            key_id: None,
            tags: meta.tags.clone(),
        };
        let est_in = u64::try_from(estimated_input).unwrap_or(0);
        let est_out = u64::try_from(provider_default_output).unwrap_or(0);
        if let spendwall_policy::RateLimitDecision::Denied { id, which, retry_after_secs } =
            s.rate_limiter.check(&rl_axes, est_in, est_out, std::time::Instant::now())
        {
            crate::audit_emit::emit_rate_limited_audit(
                &s.audit_tx,
                &agent_id,
                provider,
                Some(preview.model.clone()),
                &id,
                estimated_cents,
                meta.tags.clone(),
                started_total.elapsed(),
            )
            .await;
            return rate_limited_429(id, which.as_str(), retry_after_secs);
        }
    }

    // Tier 2 team-aware enforcement: resolve this request's team from the SAME
    // source ingest uses on the proxy path — `agent_assignments[agent_id]` via
    // the shared `AgentTeamResolver` (the audit writer resolves the recorded
    // spend_event's team through the identical type/cache). So a team-scoped cap
    // enforces against exactly the team the resulting event is attributed to.
    // `None` (unassigned agent) matches only global caps.
    let team_id = s.team_resolver.team_for(agent_id.as_str()).await;

    let sr = SpendRequest {
        agent_id: agent_id.clone(),
        provider: provider.to_string(),
        model: preview.model.clone(),
        tags: meta.tags.clone(),
        estimated_cost_cents: estimated_cents,
        // Proxy traffic doesn't ride a UDS, so no peer-creds: no app label
        // is available for per-app caps to scope on. Recorded as `None`.
        app: None,
        // Proxy traffic is not virtual-key authenticated (it uses the upstream
        // provider key, not a swk_ bearer), so no key attribution.
        key_id: None,
        team_id,
    };

    let decision = match s.policy.evaluate(sr).await {
        Ok(d) => d,
        Err(_) => {
            if s.fail_open_on_policy_unavailable {
                // Fail-open: policy unavailable → allow with empty alerts.
                // This is the default — preserving app availability at the
                // cost of brief cap-bypass while the policy actor recovers.
                tracing::warn!("policy unavailable; failing open");
                PolicyDecision::default()
            } else {
                // Fail-closed: deny the request rather than make an upstream
                // API call we can't bill against any cap. 503 is the right
                // code here because the request was *never* evaluated — we
                // don't know if it would have been blocked, and 503 lets
                // well-behaved clients retry with backoff once the policy
                // engine recovers (vs 402 which would imply "your spend is
                // blocked, do not retry").
                tracing::warn!("policy unavailable; failing closed (503)");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(serde_json::json!({
                        "error": {
                            "type": "policy_unavailable",
                            "message": "Spendwall policy engine is unavailable; request denied per fail_closed policy"
                        }
                    })),
                )
                    .into_response();
            }
        }
    };

    // Created up front so a consumed grant can be linked to the spend event
    // this request will record (spend_events.id == request_id).
    let request_id = RequestId::new();

    // Tracks the audit `decision_str` and `outcome` for the ApprovalRequired
    // branch — overrides the default mapping derived from `decision` only.
    let mut approval_audit_override: Option<(&'static str, Outcome)> = None;

    // Advisory anomaly flag attached to the response header. Computed in the
    // Allowed arm below; injected into whichever response branch returns.
    let mut anomaly_header: Option<&'static str> = None;

    match &decision {
        PolicyDecision::Blocked { cap_id, projected_cents, limit_cents, .. } => {
            crate::audit_emit::emit_blocked_audit(
                &s.audit_tx,
                &agent_id,
                provider,
                Some(preview.model.clone()),
                cap_id.clone(),
                estimated_cents,
                meta.tags.clone(),
                started_total.elapsed(),
            )
            .await;
            fire_alert(
                s.alerts.clone(),
                spendwall_alerts::AlertKind::CapBlocked,
                spendwall_alerts::Severity::Critical,
                agent_id.to_string(),
                format!(
                    "blocked: cap {cap_id} would project {projected_cents}\u{a2} over {limit_cents}\u{a2} limit"
                ),
                serde_json::json!({
                    "cap_id": cap_id.to_string(),
                    "provider": provider,
                    "projected_cents": projected_cents,
                    "limit_cents": limit_cents,
                }),
            );
            let appeal = appeal_url(cap_id);
            return blocked_402(cap_id.clone(), *projected_cents, *limit_cents, appeal).into_response();
        }
        PolicyDecision::ApprovalRequired { approval_caps, .. } => {
            let axes = ScopeAxes {
                agent_id: agent_id.to_string(),
                provider: provider.to_string(),
                model: preview.model.clone(),
                app: None,    // proxy traffic has no UDS peer creds
                key_id: None, // proxy traffic is not virtual-key authenticated
                tags: meta.tags.clone(),
            };
            // Enforcement fast-path: a live grant covering this call
            // authorizes it with no human round-trip. Errors fall through
            // to the inline hold — a human can still approve.
            let consumed = match try_consume(
                &s.pool,
                &s.events,
                &axes,
                estimated_cents,
                Some(request_id.as_str()),
                ConsumptionSource::Proxy,
            )
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("try_consume failed; falling back to inline hold: {e}");
                    None
                }
            };
            if let Some(c) = consumed {
                tracing::info!(approval_id = %c.approval_id,
                    remaining_cents = c.remaining_cents, "consumed pre-approval grant");
                approval_audit_override = Some(("approval_consumed", Outcome::ApprovalGranted));
            } else {
                // No grant — today's inline hold, verbatim.
                let approval_caps_str: Vec<String> = approval_caps.iter().map(|c| c.to_string()).collect();
                fire_alert(
                    s.alerts.clone(),
                    spendwall_alerts::AlertKind::ApprovalRequested,
                    spendwall_alerts::Severity::Warning,
                    agent_id.to_string(),
                    format!("approval requested for caps {approval_caps_str:?}"),
                    serde_json::json!({
                        "approval_caps": approval_caps_str,
                        "provider": provider,
                    }),
                );
                // Stored as a real ScopePredicate so it round-trips: the old
                // hand-rolled json! used the key "model", which ScopePredicate
                // deserializes as no model constraint at all.
                let scope_pred_json = serde_json::to_string(&ScopePredicate {
                    agent_id: Some(agent_id.to_string()),
                    provider: Some(provider.to_string()),
                    model_glob: Some(preview.model.clone()),
                    app: None,
                    key_id: None,
                    tags: Default::default(),
                })
                .unwrap_or_else(|_| "{}".into());
                let outcome = create_and_wait(
                    &s.pool,
                    &agent_id,
                    &format!("{provider}/{}", preview.model),
                    estimated_cents,
                    None,
                    scope_pred_json,
                    s.approval_ttl,
                    300,
                    &s.events,
                )
                .await;
                match outcome {
                    Ok((approval_id, HoldOutcome::Granted)) => {
                        // The human approved THIS request: drain the grant
                        // immediately so it cannot linger as standing
                        // authority. Failure is non-fatal (human-approved).
                        if let Err(e) =
                            consume_inline_grant(&s.pool, &s.events, &approval_id, request_id.as_str()).await
                        {
                            tracing::warn!(approval_id = %approval_id,
                                "inline self-consume failed: {e}");
                        }
                        approval_audit_override = Some(("approval_granted", Outcome::ApprovalGranted));
                    }
                    Ok((_, HoldOutcome::Denied)) => {
                        let cap = approval_caps
                            .first()
                            .cloned()
                            .unwrap_or_else(|| spendwall_core::CapId::parse("approval").unwrap());
                        let appeal = appeal_url(&cap);
                        let resp = blocked_402(cap.clone(), estimated_cents, 0, appeal).into_response();
                        let elapsed_ms = elapsed_ms_i64(started_total);
                        let ev = AuditEvent {
                            spend: SpendEvent {
                                request_id: RequestId::new(),
                                ts: chrono::Utc::now(),
                                agent_id: agent_id.clone(),
                                provider: provider.to_string(),
                                model: Some(preview.model.clone()),
                                source: Source::Proxy,
                                input_tokens: None,
                                output_tokens: None,
                                estimated_cost_cents: estimated_cents,
                                actual_cost_cents: None,
                                ttft_ms: None,
                                // Proxy path: team resolved by the audit writer from agent_assignments.
                                team_id: None,
                                tags: meta.tags.clone(),
                            },
                            decision_str: "approval_denied".into(),
                            binding_caps: vec![cap],
                            upstream_status: None,
                            duration_ms: Some(elapsed_ms),
                            outcome: Outcome::ApprovalDenied,
                            peer: None,
                        };
                        let _ = s.audit_tx.try_send(ev);
                        return resp;
                    }
                    Ok((_, HoldOutcome::Timeout)) => {
                        let cap = approval_caps.first().cloned();
                        let elapsed_ms = elapsed_ms_i64(started_total);
                        let ev = AuditEvent {
                            spend: SpendEvent {
                                request_id: RequestId::new(),
                                ts: chrono::Utc::now(),
                                agent_id: agent_id.clone(),
                                provider: provider.to_string(),
                                model: Some(preview.model.clone()),
                                source: Source::Proxy,
                                input_tokens: None,
                                output_tokens: None,
                                estimated_cost_cents: estimated_cents,
                                actual_cost_cents: None,
                                ttft_ms: None,
                                // Proxy path: team resolved by the audit writer from agent_assignments.
                                team_id: None,
                                tags: meta.tags.clone(),
                            },
                            decision_str: "approval_timeout".into(),
                            binding_caps: cap.map(|c| vec![c]).unwrap_or_default(),
                            upstream_status: None,
                            duration_ms: Some(elapsed_ms),
                            outcome: Outcome::ApprovalTimeout,
                            peer: None,
                        };
                        let _ = s.audit_tx.try_send(ev);
                        return (
                            StatusCode::GATEWAY_TIMEOUT,
                            axum::Json(serde_json::json!({
                                "error": { "type": "approval_timeout" }
                            })),
                        )
                            .into_response();
                    }
                    Err(e) => {
                        return (StatusCode::INTERNAL_SERVER_ERROR, format!("approval flow: {e}"))
                            .into_response();
                    }
                }
            }
        }
        PolicyDecision::Allowed { alert_caps, approaching_caps } => {
            // `alert_caps` fires at 100% (cap exceeded). `approaching_caps`
            // fires the *first time* this request crosses 80%. They are
            // dispatched separately so operators can distinguish "warning"
            // from "exceeded" — same channel, different message body.
            // Approaching fires first because chronologically the warning
            // crossing happens at a lower utilization than the exceedance.
            if !approaching_caps.is_empty() {
                let approaching_str: Vec<String> = approaching_caps.iter().map(|c| c.to_string()).collect();
                fire_alert(
                    s.alerts.clone(),
                    spendwall_alerts::AlertKind::CapAlert,
                    spendwall_alerts::Severity::Info,
                    agent_id.to_string(),
                    format!("cap approaching 80% on {approaching_str:?}"),
                    serde_json::json!({
                        "approaching_caps": approaching_str,
                        "provider": provider,
                    }),
                );
            }
            if !alert_caps.is_empty() {
                let alert_caps_str: Vec<String> = alert_caps.iter().map(|c| c.to_string()).collect();
                fire_alert(
                    s.alerts.clone(),
                    spendwall_alerts::AlertKind::CapAlert,
                    spendwall_alerts::Severity::Warning,
                    agent_id.to_string(),
                    format!("approaching cap on {alert_caps_str:?}"),
                    serde_json::json!({
                        "alert_caps": alert_caps_str,
                        "provider": provider,
                    }),
                );
            }

            // Advisory per-event cost-outlier check (read-only; never blocks).
            if let Some(det) = s.anomaly.check_event(agent_id.as_str(), estimated_cents) {
                anomaly_header = Some("cost_outlier");
                if s.anomaly.should_alert(
                    agent_id.as_str(),
                    spendwall_anomaly::AnomalyKind::EventCost,
                    chrono::Utc::now().timestamp_millis(),
                ) {
                    fire_alert(
                        s.alerts.clone(),
                        spendwall_alerts::AlertKind::SpendAnomaly,
                        det.severity,
                        agent_id.to_string(),
                        det.message.clone(),
                        serde_json::json!({
                            "kind": "event_cost",
                            "z_score": det.z_score,
                            "observed_cents": det.observed_cents,
                        }),
                    );
                }
                // Persist the detection off the hot path.
                let pool = s.pool.clone();
                let aid = agent_id.to_string();
                let rid = request_id.as_str().to_string();
                tokio::spawn(async move {
                    let id = uuid::Uuid::now_v7().to_string();
                    if let Err(e) = spendwall_anomaly::baselines::insert_detection(
                        &pool,
                        &id,
                        chrono::Utc::now(),
                        &aid,
                        &det,
                        Some(&rid),
                        None,
                    )
                    .await
                    {
                        tracing::warn!("anomaly: insert_detection: {e}");
                    }
                });
            }
        }
    }

    // Strip Spendwall headers before forwarding.
    strip_spendwall_headers(&mut headers);

    // OpenAI streaming requests need `stream_options.include_usage: true` so
    // the upstream emits a terminal usage chunk that our side-channel parser
    // can read for post-stream audit accounting. The injection is transparent
    // (no-op when `stream` is missing/false; honors caller-set values) and
    // touches only the upstream wire body — the original `body` bytes are
    // still used downstream for tokenization. Falls back to the unmodified
    // body on any JSON-parse error so we never block a request the buffered
    // path would have served.
    let upstream_body: Vec<u8> = if preview.stream && provider == "openai" {
        crate::body::inject_openai_include_usage(&body).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "inject_openai_include_usage failed; forwarding original body");
            body.to_vec()
        })
    } else {
        body.to_vec()
    };

    let started = std::time::Instant::now();
    let token = s.kill_switch.token_for(&agent_id);

    // The forward future yields the upstream response, racing the kill-switch
    // token so an in-flight kill aborts the connection (same `tokio::select!`
    // shape as before; failover happens entirely inside `forward_fut`, before
    // any byte streams). Two shapes:
    //   * `Route::Default` (gateway_targets == None): legacy single-upstream
    //     forward, byte-identical to today — per-request 60s-timeout client,
    //     today's BAD_GATEWAY + unreachable-audit error handling, no failover.
    //   * `Route::Forward(targets)`: failover loop over the ordered members
    //     using the SHARED gateway client + per-member header overrides,
    //     recording each attempt's Ok/Fail into the circuit breaker.
    let forward_fut = async {
        match &gateway_targets {
            None => {
                // --- Legacy single-upstream path (Route::Default) ----------
                let client =
                    match reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build() {
                        Ok(c) => c,
                        Err(e) => {
                            return ForwardResult::Fatal(
                                (StatusCode::INTERNAL_SERVER_ERROR, format!("client: {e}")).into_response(),
                            )
                        }
                    };
                let url = format!(
                    "{}{upstream_path}",
                    if provider == "anthropic" { &s.upstream_anthropic } else { &s.upstream_openai }
                );
                let mut req = client.post(&url).body(upstream_body.clone());
                for (k, v) in headers.iter() {
                    if let Ok(vs) = v.to_str() {
                        req = req.header(k.as_str(), vs);
                    }
                }
                match req.send().await {
                    Ok(r) => ForwardResult::Resp(r),
                    Err(e) => ForwardResult::Unreachable(Some(e.to_string())),
                }
            }
            Some(targets) => {
                // --- Failover loop (Route::Forward) ------------------------
                for target in targets {
                    let url = format!("{}{upstream_path}", target.base_url);
                    let mut req = s.gateway.client().post(&url).body(upstream_body.clone());
                    // Forward the (already Spendwall-stripped) client headers,
                    // then apply per-member overrides last so they win.
                    for (k, v) in headers.iter() {
                        if let Ok(vs) = v.to_str() {
                            req = req.header(k.as_str(), vs);
                        }
                    }
                    for (k, v) in &target.headers {
                        req = req.header(k.as_str(), v.as_str());
                    }
                    match req.send().await {
                        Ok(r) => {
                            let st = r.status();
                            if st.as_u16() == 429 || st.is_server_error() {
                                // Retryable HTTP failure → mark the member down
                                // and advance to the next target.
                                s.gateway.record(
                                    &target.pool,
                                    target.member_idx,
                                    spendwall_gateway::Outcome::Fail,
                                );
                                continue;
                            }
                            // Success (2xx) OR non-retryable (other 4xx): the
                            // upstream answered, so the member is healthy — do
                            // NOT fail over a 4xx, it's the caller's error.
                            s.gateway.record(&target.pool, target.member_idx, spendwall_gateway::Outcome::Ok);
                            return ForwardResult::Resp(r);
                        }
                        Err(_) => {
                            // Connection-level error (connect/timeout) →
                            // retryable; mark member down and try the next.
                            s.gateway.record(
                                &target.pool,
                                target.member_idx,
                                spendwall_gateway::Outcome::Fail,
                            );
                            continue;
                        }
                    }
                }
                // All targets exhausted (every member errored or returned a
                // retryable 5xx/429). Spec §6 wants a 503 here regardless of the
                // last status, so collapse to Unreachable.
                ForwardResult::Unreachable(None)
            }
        }
    };

    let forward_result = tokio::select! {
        _ = token.cancelled() => {
            // Drop the in-flight reqwest future(s) to abort the connection.
            let elapsed_ms = elapsed_ms_i64(started);
            let ev = AuditEvent {
                spend: SpendEvent {
                    request_id: request_id.clone(),
                    ts: chrono::Utc::now(),
                    agent_id: agent_id.clone(),
                    provider: provider.to_string(),
                    model: Some(preview.model.clone()),
                    source: Source::Proxy,
                    input_tokens: None,
                    output_tokens: None,
                    estimated_cost_cents: estimated_cents,
                    actual_cost_cents: None,
                    // Kill-switched before any upstream byte streamed — no TTFT.
                    ttft_ms: None,
                    // Proxy path: team resolved by the audit writer from agent_assignments.
                    team_id: None,
                    tags: meta.tags.clone(),
                },
                decision_str: approval_audit_override
                    .map(|(s, _)| s.to_string())
                    .unwrap_or_else(|| decision_str(&decision)),
                binding_caps: collect_binding_caps(&decision),
                upstream_status: None,
                duration_ms: Some(elapsed_ms),
                outcome: Outcome::ClientCancelled,
                peer: None,
            };
            let _ = s.audit_tx.try_send(ev);
            return (StatusCode::from_u16(499).unwrap(), "kill switch fired").into_response();
        }
        r = forward_fut => r,
    };

    let upstream_resp = match forward_result {
        ForwardResult::Resp(r) => r,
        ForwardResult::Fatal(resp) => return resp,
        ForwardResult::Unreachable(detail) => {
            crate::audit_emit::emit_unreachable_audit(
                &s.audit_tx,
                &agent_id,
                provider,
                Some(preview.model.clone()),
                estimated_cents,
                meta.tags.clone(),
                started_total.elapsed(),
            )
            .await;
            // Route::Default keeps today's 502 BAD_GATEWAY (incl. the `detail`
            // field, byte-identical); the failover path (gateway_targets ==
            // Some) returns 503 once all members are exhausted, per spec §5
            // step 6.
            return if gateway_targets.is_some() {
                crate::responses::service_unavailable_503().into_response()
            } else {
                (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(serde_json::json!({
                        "error": {"type": "upstream_unreachable", "detail": detail.unwrap_or_default()}
                    })),
                )
                    .into_response()
            };
        }
    };

    let status = upstream_resp.status();
    let upstream_status = status.as_u16() as i32;

    // Streaming branch: when the request body set `"stream": true` AND the
    // upstream wire format is one we recognize (Anthropic SSE or OpenAI SSE),
    // return a byte-fidelity passthrough body and emit the audit row from a
    // spawned finalizer once the stream closes. The buffered logic below is
    // intentionally skipped (audit double-emission would otherwise occur).
    // Other provider strings fall through to the buffered path; byte fidelity
    // is not violated and accounting degrades to the buffered-with-empty-usage
    // shape.
    if preview.stream && (provider == "anthropic" || provider == "openai") {
        let upstream_headers = upstream_resp.headers().clone();
        let bytes_stream = upstream_resp.bytes_stream();

        // Wrap the upstream bytes stream in the cancel-aware passthrough so
        // a kill-switch or client disconnect is detected and recorded. The
        // TTFT receiver fires with the first-byte arrival instant; the
        // finalizer subtracts `started` (upstream dispatch) to derive TTFT.
        let kill_token = s.kill_switch.token_for(&agent_id);
        let (cancellable, outcome_rx, ttft_rx) =
            crate::cancellation::cancel_aware_passthrough_with_ttft(bytes_stream, kill_token);

        let audit_tx = s.audit_tx.clone();
        let events = s.events.clone();
        // Capture all ctx fields now; `cancel_outcome` is received inside the
        // spawned finalizer from `outcome_rx` after the stream drains.
        let ctx_agent_id = agent_id.clone();
        let ctx_request_id = request_id.clone();
        let ctx_provider = provider.to_string();
        let ctx_model = preview.model.clone();
        let ctx_tags = meta.tags.clone();
        let ctx_pricing = pricing.clone();
        let ctx_default_decision_str = decision_str(&decision);
        let ctx_binding_caps = collect_binding_caps(&decision);
        let ctx_approval_audit_override = approval_audit_override;
        let ctx_started = started;
        let ctx_estimated_cents = estimated_cents;
        let ctx_upstream_status = status;

        // 120s is an upper bound on the post-stream finalizer's wait. The
        // reqwest client at the top of this fn already enforces a 60s
        // request timeout, so any stalled upstream surfaces as a
        // `bytes_stream` error well before this fires; the spawned parser
        // task sees `side_tx` drop and exits, `usage_rx` resolves to `None`
        // promptly. The 2x headroom covers the case where the stream
        // completes successfully near the 60s mark and the parser still
        // needs a few ticks to drain the side channel and emit the final
        // usage event.
        let finalize_timeout = std::time::Duration::from_secs(120);

        let response_body = match provider {
            "anthropic" => {
                let (passthrough, mut usage_rx) = crate::streaming::passthrough_anthropic(cancellable);
                let mut outcome_rx = outcome_rx;
                tokio::spawn(async move {
                    let usage_opt =
                        tokio::time::timeout(finalize_timeout, usage_rx.recv()).await.ok().flatten();
                    let cancel_outcome = outcome_rx
                        .recv()
                        .await
                        .unwrap_or(crate::cancellation::CancelOutcome::Completed { bytes_seen: 0 });
                    // TTFT: first-byte instant minus dispatch instant. `Err`
                    // (sender dropped, no bytes streamed) → None.
                    let ttft_ms = ttft_rx.await.ok().map(|first| {
                        i64::try_from(first.saturating_duration_since(ctx_started).as_millis())
                            .unwrap_or(i64::MAX)
                    });
                    let ctx = crate::audit_emit::StreamingAuditCtx {
                        agent_id: ctx_agent_id,
                        request_id: ctx_request_id,
                        provider: ctx_provider,
                        model: ctx_model,
                        tags: ctx_tags,
                        pricing: ctx_pricing,
                        default_decision_str: ctx_default_decision_str,
                        binding_caps: ctx_binding_caps,
                        approval_audit_override: ctx_approval_audit_override,
                        started: ctx_started,
                        estimated_cents: ctx_estimated_cents,
                        upstream_status: ctx_upstream_status,
                        cancel_outcome,
                        ttft_ms,
                    };
                    crate::audit_emit::emit_streaming_audit(&audit_tx, &events, ctx, usage_opt).await;
                });
                Body::from_stream(passthrough)
            }
            "openai" => {
                let (passthrough, mut usage_rx) = crate::streaming::passthrough_openai(cancellable);
                let mut outcome_rx = outcome_rx;
                tokio::spawn(async move {
                    let usage_opt =
                        tokio::time::timeout(finalize_timeout, usage_rx.recv()).await.ok().flatten();
                    let cancel_outcome = outcome_rx
                        .recv()
                        .await
                        .unwrap_or(crate::cancellation::CancelOutcome::Completed { bytes_seen: 0 });
                    // TTFT: first-byte instant minus dispatch instant. `Err`
                    // (sender dropped, no bytes streamed) → None.
                    let ttft_ms = ttft_rx.await.ok().map(|first| {
                        i64::try_from(first.saturating_duration_since(ctx_started).as_millis())
                            .unwrap_or(i64::MAX)
                    });
                    let ctx = crate::audit_emit::StreamingAuditCtx {
                        agent_id: ctx_agent_id,
                        request_id: ctx_request_id,
                        provider: ctx_provider,
                        model: ctx_model,
                        tags: ctx_tags,
                        pricing: ctx_pricing,
                        default_decision_str: ctx_default_decision_str,
                        binding_caps: ctx_binding_caps,
                        approval_audit_override: ctx_approval_audit_override,
                        started: ctx_started,
                        estimated_cents: ctx_estimated_cents,
                        upstream_status: ctx_upstream_status,
                        cancel_outcome,
                        ttft_ms,
                    };
                    crate::audit_emit::emit_streaming_audit_openai(&audit_tx, &events, ctx, usage_opt).await;
                });
                Body::from_stream(passthrough)
            }
            _ => unreachable!("provider gate above restricts to anthropic | openai"),
        };

        let mut response = Response::new(response_body);
        *response.status_mut() = status;
        *response.headers_mut() = upstream_headers;
        if let Some(v) = anomaly_header {
            response.headers_mut().insert("x-spendwall-anomaly", axum::http::HeaderValue::from_static(v));
        }
        return response;
    }

    // Capture upstream headers before the body is consumed — needed for the
    // gateway cache store (status + filtered headers + body). Cheap clone; the
    // buffered response path itself does not propagate these (status only).
    let upstream_headers_for_cache = upstream_resp.headers().clone();
    let resp_bytes = upstream_resp.bytes().await.unwrap_or_default();

    // Opt-in response cache (spec §5 step 5 / §7): only on the failover
    // (gateway-routed) path, for a non-streaming 2xx. `maybe_store` re-checks
    // the pool's `cache=true` flag + non-streaming + 2xx internally, so this
    // is a no-op unless the matched pool opted in. Header set is filtered to
    // drop hop-by-hop + `set-cookie` per §7. The store is bytes-in-memory
    // only; nothing here touches audit / SpendEvent / metrics.
    if gateway_targets.is_some() && !preview.stream && status.is_success() {
        let filtered_headers: Vec<(String, String)> = upstream_headers_for_cache
            .iter()
            .filter_map(|(k, v)| {
                let name = k.as_str().to_ascii_lowercase();
                if is_hop_by_hop(&name) || name == "set-cookie" {
                    return None;
                }
                v.to_str().ok().map(|vs| (name, vs.to_string()))
            })
            .collect();
        let cached = spendwall_gateway::CachedResponse {
            status: status.as_u16(),
            headers: filtered_headers,
            body: resp_bytes.to_vec(),
        };
        let desc = spendwall_gateway::RequestDesc {
            wire: provider,
            model: &preview.model,
            agent: meta.agent_id.as_deref(),
            tags: &meta.tags,
            path: upstream_path,
            streaming: preview.stream,
        };
        s.gateway.maybe_store(&desc, &body, &cached).await;
    }

    // Post-flight: parse usage if present, compute actual cost, audit.
    let (input_tok, output_tok) = parse_usage(provider, &resp_bytes);
    let actual_cents = if status.is_success() {
        pricing
            .lookup(provider, &preview.model)
            .map(|p| p.estimate_cents(input_tok.unwrap_or(0), output_tok.unwrap_or(0)))
    } else {
        None
    };

    // For the approval-granted path: if the upstream call succeeded, the
    // audit event records `approval_granted`/`ApprovalGranted` instead of the
    // generic `allowed`/`Success`. If the upstream call failed, the upstream
    // error wins (we still want to know what the upstream said).
    let (decision_str_final, outcome) = match (status.is_success(), approval_audit_override) {
        (true, Some((d, o))) => (d.to_string(), o),
        (true, None) => (decision_str(&decision), Outcome::Success),
        (false, _) => (decision_str(&decision), Outcome::UpstreamError),
    };
    let elapsed_ms = elapsed_ms_i64(started);
    let ev = AuditEvent {
        spend: SpendEvent {
            request_id: request_id.clone(),
            ts: chrono::Utc::now(),
            agent_id: agent_id.clone(),
            provider: provider.to_string(),
            model: Some(preview.model.clone()),
            source: Source::Proxy,
            input_tokens: input_tok,
            output_tokens: output_tok,
            estimated_cost_cents: estimated_cents,
            actual_cost_cents: actual_cents,
            // Non-streaming (buffered) path: TTFT is ill-defined — the whole
            // response arrives at once. Recorded as None honestly; the total
            // latency lives in `duration_ms` above. See SpendEvent::ttft_ms.
            ttft_ms: None,
            // Proxy path: team resolved by the audit writer from agent_assignments.
            team_id: None,
            tags: meta.tags.clone(),
        },
        decision_str: decision_str_final,
        binding_caps: collect_binding_caps(&decision),
        upstream_status: Some(upstream_status),
        duration_ms: Some(elapsed_ms),
        outcome,
        peer: None,
    };
    let _ = s.audit_tx.try_send(ev);
    s.events.send(PanelEvent::SpendObserved {
        agent_id: agent_id.to_string(),
        cost_cents: actual_cents.unwrap_or(estimated_cents),
    });

    let mut resp = Response::new(Body::from(resp_bytes));
    *resp.status_mut() = status;
    if let Some(v) = anomaly_header {
        resp.headers_mut().insert("x-spendwall-anomaly", axum::http::HeaderValue::from_static(v));
    }
    resp
}

/// Outcome of the forward future raced against the kill-switch in `serve`.
/// Keeps the failover loop's branching out of the `tokio::select!` body so the
/// kill-switch cancellation arm stays a single, verbatim block.
enum ForwardResult {
    /// An upstream answered (any status — the buffered/streaming branch maps
    /// 2xx/non-2xx as before).
    Resp(reqwest::Response),
    /// All attempts failed at the connection level (or the loop exhausted all
    /// retryable members). Optional detail is the legacy single-upstream error
    /// string, included only on the `Route::Default` 502 to stay byte-identical.
    Unreachable(Option<String>),
    /// A pre-send fatal (e.g. client builder failure) → return the response
    /// verbatim. Only the legacy path can produce this.
    Fatal(Response),
}

/// `true` for HTTP/1.1 hop-by-hop headers that must not be cached or relayed.
/// Used to filter the header set stored in the gateway response cache (§7).
fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

/// Build an axum `Response` from a gateway `CachedResponse` (status + filtered
/// headers + body). Header values that no longer parse are skipped; a bad
/// status falls back to 200. The cached bytes are returned verbatim.
fn cached_response_to_axum(cached: spendwall_gateway::CachedResponse) -> Response {
    let mut resp = Response::new(Body::from(cached.body));
    *resp.status_mut() = StatusCode::from_u16(cached.status).unwrap_or(StatusCode::OK);
    let headers = resp.headers_mut();
    for (k, v) in &cached.headers {
        if let (Ok(name), Ok(val)) =
            (axum::http::HeaderName::from_bytes(k.as_bytes()), axum::http::HeaderValue::from_str(v))
        {
            headers.insert(name, val);
        }
    }
    resp
}

/// Pure helper: does this agent+estimate trip the advisory cost-outlier flag?
/// Returns the header value to attach, if any. Extracted as a thin tested
/// wrapper around `check_event` so the detection→header decision can be
/// unit-tested without driving a full upstream request. The production path in
/// `serve` deliberately does NOT call this (it runs `check_event` once inline,
/// reusing the `Detection` for the alert + persistence), so there is no
/// redundant detector call on the hot path — hence `#[cfg(test)]`: it exists
/// solely for the unit test and would be dead code in the release build.
#[cfg(test)]
pub(crate) fn anomaly_header_for(
    detector: &spendwall_anomaly::AnomalyDetector,
    agent_id: &str,
    estimated_cents: i64,
) -> Option<&'static str> {
    detector.check_event(agent_id, estimated_cents).map(|_| "cost_outlier")
}

fn elapsed_ms_i64(started: std::time::Instant) -> i64 {
    let m = started.elapsed().as_millis();
    if m > i64::MAX as u128 {
        i64::MAX
    } else {
        m as i64
    }
}

fn decision_str(d: &PolicyDecision) -> String {
    match d {
        PolicyDecision::Allowed { alert_caps, .. } if !alert_caps.is_empty() => "allowed_with_alert".into(),
        // "approaching" is a distinct row tag from plain "allowed" so audit
        // queries can count first-crossing events without joining on the
        // notification stream. Alert wins over approaching in the label
        // because alert is the strictly stronger signal.
        PolicyDecision::Allowed { approaching_caps, .. } if !approaching_caps.is_empty() => {
            "allowed_approaching".into()
        }
        PolicyDecision::Allowed { .. } => "allowed".into(),
        PolicyDecision::Blocked { .. } => "blocked".into(),
        PolicyDecision::ApprovalRequired { .. } => "approval_required".into(),
    }
}

fn collect_binding_caps(d: &PolicyDecision) -> Vec<CapId> {
    // Returns the caps that *drove* the decision outcome. Approaching caps
    // are deliberately excluded — they're a parallel notification signal,
    // not a decision driver. Mixing them in would make audit queries that
    // group by binding cap double-count rows.
    match d {
        PolicyDecision::Allowed { alert_caps, .. } => alert_caps.clone(),
        PolicyDecision::Blocked { cap_id, .. } => vec![cap_id.clone()],
        PolicyDecision::ApprovalRequired { approval_caps, .. } => approval_caps.clone(),
    }
}

fn parse_usage(provider: &str, body: &[u8]) -> (Option<i64>, Option<i64>) {
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (None, None),
    };
    match provider {
        "anthropic" => (v["usage"]["input_tokens"].as_i64(), v["usage"]["output_tokens"].as_i64()),
        _ => (
            v["usage"]["prompt_tokens"].as_i64().or_else(|| v["usage"]["input_tokens"].as_i64()),
            v["usage"]["completion_tokens"].as_i64().or_else(|| v["usage"]["output_tokens"].as_i64()),
        ),
    }
}

#[cfg(test)]
pub fn __test_decision_str(d: &PolicyDecision) -> String {
    decision_str(d)
}
