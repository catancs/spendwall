use crate::shutdown::{wait_for_signal, ShutdownToken};
use anyhow::{Context, Result};
use spendwall_audit::migrations::run_migrations;
use spendwall_audit::{
    open_pool, reconcile_loop, AnthropicReconciler, AuditQuery, AuditWriter, OpenAIReconciler, Reconciler,
    StripeReconciler,
};
use spendwall_config::watcher::PricingWatcher;
use spendwall_config::{Config, ConfigHandle, ConfigWatcher, PricingHandle};
use spendwall_panel::{build_router, AppState, CsrfStore, PanelEventSender};
use spendwall_policy::kill_switch::KillSwitchMap;
use spendwall_policy::{
    types::PolicyState, CapsFile, CapsWatcher, PolicyEngine, RateLimiter, RateLimitsFile, RateLimitsWatcher,
};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

pub async fn run(dir: PathBuf) -> Result<()> {
    run_until(dir, ShutdownToken::new(), true, None).await
}

/// Run the daemon with a caller-supplied shutdown token and no console signal
/// handler. Entry point for the Windows service: its SCM control handler
/// triggers `shutdown` on STOP/SHUTDOWN (see `service::run_service`).
#[cfg(windows)]
pub async fn run_with_shutdown(dir: PathBuf, shutdown: ShutdownToken) -> Result<()> {
    run_until(dir, shutdown, false, None).await
}

#[cfg(test)]
pub async fn run_for_test(dir: PathBuf, deadline: Duration) -> Result<()> {
    let token = ShutdownToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(deadline).await;
        t2.trigger();
    });
    run_until(dir, token, false, Some(0)).await
}

#[cfg(test)]
pub async fn run_for_test_random_ports(dir: PathBuf, deadline: Duration) -> Result<()> {
    // OS-picks ports for panel + proxy by setting them to 0; useful for tests
    // that want to assert the listeners actually bound without colliding.
    let token = ShutdownToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(deadline).await;
        t2.trigger();
    });
    run_until(dir, token, false, Some(0)).await
}

async fn run_until(
    dir: PathBuf,
    shutdown: ShutdownToken,
    install_signal_handler: bool,
    panel_port_override: Option<u16>,
) -> Result<()> {
    let cfg_path = dir.join("config.toml");
    let mut cfg = if cfg_path.exists() {
        Config::load_from_path(&cfg_path).context("load config")?
    } else {
        Config::default()
    };
    cfg.apply_env_overrides();
    cfg.validate().context("config validation after env overrides")?;
    // Install the Prometheus recorder before anything records metrics (the audit
    // writer below emits into it). `.ok()`: a re-install in-process (test re-runs)
    // errors benignly; metrics recorded before install are silent no-ops.
    let metrics_handle = crate::metrics_endpoint::install_recorder().ok();
    // Optional OTel-GenAI metric export (gated by config; None = disabled).
    // The guard must outlive the run loop — dropping it stops export. A bad
    // endpoint is non-fatal: log and continue without OTel.
    let _otel_provider =
        cfg.observability.otel_endpoint.as_deref().and_then(|ep| match crate::otel_endpoint::init_otel(ep) {
            Ok(p) => {
                tracing::info!("otel metrics exporting to {ep}");
                Some(p)
            }
            Err(e) => {
                tracing::warn!("otel export disabled: failed to init exporter for {ep}: {e}");
                None
            }
        });
    if let Some(p) = panel_port_override {
        // Tests run with port 0 (OS picks); also override proxy port so two
        // tests in parallel never collide on 4748, and force the UDS into
        // the test dir so concurrent tests don't trip over each other on
        // a single $HOME socket.
        cfg.listeners.panel.port = p;
        cfg.listeners.proxy.port = p;
        cfg.listeners.sdk_uds.path = dir.join("spendwall.sock").to_string_lossy().into_owned();
    }
    let cfg_handle = ConfigHandle::new(cfg.clone());
    let _watcher = ConfigWatcher::start(cfg_path.clone(), cfg_handle.clone()).ok();

    let pricing_path = dir.join("pricing.toml");
    let pricing_initial = if pricing_path.exists() {
        spendwall_config::schema::PricingTable::load_from_path(&pricing_path).unwrap_or_default()
    } else {
        spendwall_config::schema::PricingTable::default()
    };
    let pricing_handle = PricingHandle::new(pricing_initial);
    let _pricing_watcher = PricingWatcher::start(pricing_path, pricing_handle.clone()).ok();

    let db = dir.join("spendwall.db");
    let pool = open_pool(&db).await?;
    run_migrations(&pool).await?;
    // Tag-redaction config from `[redaction]` in config.toml. Cloned out
    // of the loaded Config and Arc'd so it's cheap to share with the
    // writer's flush loop. Hot-reload of redaction is intentionally not
    // wired today: a daemon restart picks up changes, which avoids the
    // race between a tag landing and the redaction policy that named it.
    let redaction = std::sync::Arc::new(cfg.redaction.clone());
    let (audit_writer_handle, audit_tx) = AuditWriter::spawn_with_redaction(pool.clone(), 4096, redaction);

    // Background sweep that times-out stale pending approvals every 30s.
    let expirer_cancel = tokio_util::sync::CancellationToken::new();
    let expirer_handle = {
        let pool = pool.clone();
        let c = expirer_cancel.clone();
        tokio::spawn(async move {
            crate::expirer::expirer_loop(pool, std::time::Duration::from_secs(30), c).await;
        })
    };

    // Spend-anomaly detector: map config → crate cfg, seed baselines from the DB.
    // Constructed here (pool + cfg are in scope) and shared by Arc into the proxy
    // and sdk_api state plus the background tick loop spawned further down (after
    // the alerts dispatcher + panel event sender exist). A disabled detector is a
    // no-op everywhere, so this is always present regardless of config.
    let anomaly = {
        let ac = cfg.anomaly.clone();
        let acfg = spendwall_anomaly::AnomalyCfg::from_parts(
            ac.enabled,
            ac.ewma_alpha,
            ac.sensitivity_k,
            ac.min_observations,
            std::time::Duration::from_secs(ac.alert_cooldown_secs),
        );
        std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(acfg))
    };
    match spendwall_anomaly::baselines::load_all(&pool).await {
        Ok(rows) => {
            for r in rows {
                match (r.kind.as_str(), r.bucket.parse::<usize>()) {
                    ("event_cost", _) => anomaly.set_event_baseline(&r.agent_id, r.baseline),
                    ("daily_spend", Ok(dow)) => anomaly.set_daily_baseline(&r.agent_id, dow, r.baseline),
                    _ => {}
                }
            }
        }
        Err(e) => tracing::warn!("anomaly: failed to load baselines: {e}"),
    }

    // Stripe webhook ingestion (Plan 4-B). The webhook handler in sdk_api
    // verifies HMAC-SHA256 signatures and forwards typed `InvoiceFinalized`
    // events onto this channel; the StripeReconciler drains it on every
    // reconcile-loop tick and applies amounts to matching spend_events
    // rows (matched by `tags.stripe_invoice_line_id`).
    //
    // If `STRIPE_WEBHOOK_SECRET` is unset the secret defaults to "" and the
    // handler will reject every request with 503 — the correct degraded
    // behavior. We log once at startup so operators understand why webhooks
    // would 503 in that state.
    let stripe_secret = std::env::var("STRIPE_WEBHOOK_SECRET").ok().unwrap_or_default();
    if stripe_secret.is_empty() {
        tracing::info!("stripe webhook: secret unset, will reject all events with 503");
    }
    let (stripe_tx, stripe_rx) = tokio::sync::mpsc::channel::<spendwall_audit::InvoiceFinalized>(1024);
    let stripe_reconciler = Arc::new(StripeReconciler::new(stripe_rx));

    // Reconciliation loop: every `cfg.reconciliation.interval_secs`, query
    // each provider for cost truth and tally drift. AnthropicReconciler
    // always runs (it's a stale-row sanity check). OpenAIReconciler only
    // runs when `OPENAI_API_KEY` is in the env — without a key we'd just
    // 401 every tick and spam logs. StripeReconciler always runs (it just
    // drains the channel; if the channel is empty the tick is a no-op).
    let reconcile_cancel = tokio_util::sync::CancellationToken::new();
    let reconcile_handle = {
        let pool = pool.clone();
        let c = reconcile_cancel.clone();
        let interval = std::time::Duration::from_secs(cfg.reconciliation.interval_secs);
        let drift_pct = cfg.reconciliation.estimate_drift_alert_pct;
        let mut providers: Vec<Arc<dyn Reconciler + Send + Sync>> = Vec::new();
        providers.push(Arc::new(AnthropicReconciler::new(std::time::Duration::from_secs(300))));
        if let Ok(api_key) = std::env::var("OPENAI_API_KEY") {
            if !api_key.is_empty() {
                let usage_base = cfg
                    .providers
                    .openai
                    .usage_base
                    .clone()
                    .unwrap_or_else(|| "https://api.openai.com".into());
                providers.push(Arc::new(OpenAIReconciler::new(usage_base, api_key, drift_pct)));
            }
        }
        providers.push(stripe_reconciler);
        tokio::spawn(async move {
            reconcile_loop(pool, providers, interval, c).await;
        })
    };

    // Load `caps.toml` at startup so the firewall is enforcing as soon as the
    // daemon binds. Missing file → empty caps (a freshly-init'd Spendwall is
    // expected to start with no caps, and we'd rather not block startup on a
    // file the operator hasn't written yet). A file that exists but fails to
    // parse aborts startup — silent recovery would let an operator believe a
    // typo'd cap was enforced when it wasn't.
    let caps_path = dir.join("caps.toml");
    let auth_path = dir.join("auth.toml");
    let caps = CapsFile::load_from_path(&caps_path)
        .with_context(|| format!("load caps from {}", caps_path.display()))?
        .caps;
    if caps.is_empty() {
        tracing::warn!(
            "no caps loaded from {} — every request will be allowed; \
             add `[[cap]]` entries to enable enforcement",
            caps_path.display()
        );
    } else {
        tracing::info!(count = caps.len(), "caps loaded from {}", caps_path.display());
    }
    // Fold each virtual key's [key.budget] into a synthetic cap on the key_id
    // axis so per-key budgets ride the same caps engine (optimistic-increment,
    // most-restrictive-wins, kill-switch) as operator caps. This reads auth.toml
    // a first time, distinct from the key_handle load further down (which must
    // come AFTER bearer self-init): a budget that fails to materialize aborts
    // startup, mirroring caps.toml parse-fail — a typo'd budget that silently
    // doesn't enforce is the dangerous failure mode.
    let mut budget_caps = Vec::new();
    {
        let startup_key_store = spendwall_auth::KeyStore::load_from_path(&auth_path)
            .with_context(|| format!("load virtual keys for budget caps from {}", auth_path.display()))?;
        for rec in startup_key_store.records() {
            if let Some(b) = &rec.budget {
                let cap = spendwall_policy::key_budget_cap(&rec.id, &b.period, b.limit_cents, &b.action)
                    .with_context(|| format!("invalid [key.budget] for virtual key '{}'", rec.id))?;
                budget_caps.push(cap);
            }
        }
    }
    if !budget_caps.is_empty() {
        tracing::info!(count = budget_caps.len(), "per-key budget caps materialized");
    }
    let policy = PolicyEngine::spawn(PolicyState { caps, kill_switch_global: false });
    // Seed the actor's separate budget-cap slice. Kept apart from the file caps
    // so the AuthWatcher (below) can swap per-key budgets live on an auth.toml
    // change without disturbing caps.toml reloads, and vice-versa.
    policy.replace_budget_caps(budget_caps).await.context("seed per-key budget caps")?;
    // Hot-reload caps.toml on edit. Best-effort: a watcher start failure is
    // logged and ignored; the daemon keeps running with the boot-time caps.
    let _caps_watcher = CapsWatcher::start(caps_path.clone(), policy.clone()).ok();

    // Multi-provider gateway (M6): load gateway.toml (missing ⇒ inert default),
    // share ONE Arc across the proxy and panel, start active health probes, and
    // hot-reload the file like caps.toml. Inert by default — with no pools/rules
    // every request takes the legacy single-upstream path unchanged.
    let gateway_toml_path = dir.join("gateway.toml");
    let gateway =
        Arc::new(spendwall_gateway::GatewayState::load(&gateway_toml_path).context("load gateway.toml")?);
    gateway.spawn_health_probes();
    let _gateway_watcher =
        spendwall_gateway::GatewayWatcher::start(gateway_toml_path.clone(), gateway.clone()).ok();
    // ---- request/token rate limiter (RPM/TPM) -------------------------------
    // Load ratelimits.toml at startup so RPM/TPM enforcement is live as soon as
    // the listeners bind. Missing file → no rules (no-op limiter), mirroring
    // caps.toml. A file that exists but fails to parse/validate aborts startup —
    // a typo'd rule that silently doesn't enforce is the dangerous failure mode.
    let ratelimits_path = dir.join("ratelimits.toml");
    let ratelimit_rules = RateLimitsFile::load_from_path(&ratelimits_path)
        .with_context(|| format!("load rate limits from {}", ratelimits_path.display()))?
        .ratelimits;
    if ratelimit_rules.is_empty() {
        tracing::info!(
            "no rate limits loaded from {} — RPM/TPM enforcement disabled; \
             add `[[ratelimit]]` entries to enable",
            ratelimits_path.display()
        );
    } else {
        tracing::info!(
            count = ratelimit_rules.len(),
            "rate limits loaded from {}",
            ratelimits_path.display()
        );
    }
    // Bound to `rl_limiter` (not `rate_limiter`) so it doesn't collide with the
    // panel's separate `spendwall_auth` login-throttle limiter defined below.
    let rl_limiter = Arc::new(RateLimiter::new(ratelimit_rules));
    // Hot-reload ratelimits.toml on edit. Best-effort like CapsWatcher.
    let _ratelimits_watcher = RateLimitsWatcher::start(ratelimits_path.clone(), rl_limiter.clone()).ok();
    // Periodically reclaim idle limiter buckets so memory tracks *active* scope
    // instances, not the historical maximum. 60s is well below typical windows;
    // a no-rules limiter prune is a cheap clear.
    let ratelimit_prune = rl_limiter.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tick.tick().await;
            ratelimit_prune.prune_idle(std::time::Instant::now());
        }
    });

    let session_secret = std::sync::Arc::new(crate::auth_init::load_or_create_session_secret(&auth_path)?);
    let bootstrap_path = dir.join("bootstrap.token");
    let bound_loopback =
        cfg.listeners.panel.bind.parse::<std::net::IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false);
    let bootstrap_token = if bound_loopback {
        None
    } else {
        Some(crate::auth_init::load_or_create_bootstrap_token(&bootstrap_path)?)
    };
    let bootstrap =
        std::sync::Arc::new(spendwall_panel::BootstrapToken::new(bootstrap_token, Some(bootstrap_path)));
    let rate_limiter = std::sync::Arc::new(spendwall_auth::ratelimit::RateLimiter::new(
        cfg.auth.login_rate_limit.attempts,
        cfg.auth.login_rate_limit.window_secs,
    ));
    let state = AppState {
        config: cfg_handle.clone(),
        policy: policy.clone(),
        audit: AuditQuery::new(pool.clone()),
        events: PanelEventSender::new(),
        csrf: Arc::new(CsrfStore::new(cfg.listeners.panel.csrf_ttl_secs)),
        kill_switch: KillSwitchMap::new(),
        caps_path: Arc::new(caps_path.clone()),
        ratelimits_path: Arc::new(ratelimits_path.clone()),
        config_path: Arc::new(cfg_path.clone()),
        labels_path: Arc::new(dir.join("labels.toml")),
        auth_path: Arc::new(auth_path.clone()),
        users: spendwall_auth::UserStore::new(pool.clone()),
        teams: spendwall_auth::TeamStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), cfg.auth.session_ttl_secs),
        rate_limiter,
        session_secret,
        bootstrap,
        gateway: gateway.clone(),
        gateway_toml_path: gateway_toml_path.clone(),
        // OIDC handshake store: state→(PKCE verifier, nonce), TTL = csrf_ttl.
        // Reused for the short-lived OIDC flow window (same ballpark TTL as CSRF).
        oidc_flows: Arc::new(spendwall_panel::oidc::OidcFlowStore::new(cfg.listeners.panel.csrf_ttl_secs)),
    };
    let panel_events = state.events.clone();
    let panel_kill_switch = state.kill_switch.clone();
    let app = build_router(state);
    let addr: SocketAddr = format!("{}:{}", cfg.listeners.panel.bind, cfg.listeners.panel.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        // Surface bind failures (most commonly "address already in use" when
        // another daemon already holds the port) instead of dying silently:
        // `spendwall start` sends our stdout/stderr to /dev/null, so without
        // this the operator gets no clue why the daemon vanished.
        tracing::error!("failed to bind panel listener on {addr}: {e}");
        anyhow::anyhow!("bind panel listener on {addr}: {e}")
    })?;
    let panel_bound = listener.local_addr().unwrap_or(addr);
    tracing::info!("panel listening on {panel_bound}");
    let make_svc = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let server = axum::serve(listener, make_svc);
    let server_handle = tokio::spawn(async move {
        let _ = server.await;
    });

    // Periodically prune expired sessions (every hour).
    let prune_pool = pool.clone();
    let prune_ttl = cfg.auth.session_ttl_secs;
    tokio::spawn(async move {
        let store = spendwall_auth::SessionStore::new(prune_pool, prune_ttl);
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if let Ok(n) = store.prune_expired().await {
                if n > 0 {
                    tracing::debug!("pruned {n} expired sessions");
                }
            }
        }
    });

    // Enforce the spend-event retention window (daily). `keep_days <= 0` is a
    // no-op in the prune fns (retain forever). interval() fires once immediately,
    // so a restart also prunes on boot. Without this, spend_events grew unbounded.
    let retention_pool = pool.clone();
    let keep_days = cfg.retention.spend_events_keep_days as i64;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(86_400));
        loop {
            tick.tick().await;
            match spendwall_audit::prune_spend_events(&retention_pool, keep_days).await {
                Ok(n) if n > 0 => tracing::info!("pruned {n} spend_events past retention"),
                Ok(_) => {}
                Err(e) => tracing::warn!("retention prune (spend_events) failed: {e}"),
            }
            match spendwall_audit::prune_anomaly_detections(&retention_pool, keep_days).await {
                Ok(n) if n > 0 => tracing::info!("pruned {n} anomaly_detections past retention"),
                Ok(_) => {}
                Err(e) => tracing::warn!("retention prune (anomaly) failed: {e}"),
            }
        }
    });

    // ---- proxy listener ------------------------------------------------------
    let proxy_addr: SocketAddr =
        format!("{}:{}", cfg.listeners.proxy.bind, cfg.listeners.proxy.port).parse()?;
    let proxy_listener = tokio::net::TcpListener::bind(proxy_addr).await.map_err(|e| {
        // Same rationale as the panel bind above: name the address and the
        // cause so a port collision is diagnosable, not a silent exit.
        tracing::error!("failed to bind proxy listener on {proxy_addr}: {e}");
        anyhow::anyhow!("bind proxy listener on {proxy_addr}: {e}")
    })?;
    let proxy_bound = proxy_listener.local_addr().unwrap_or(proxy_addr);
    let tokenizer = spendwall_config::TokenizerHandle::default();
    let anthropic_count_cfg = spendwall_proxy::CountConfig {
        client: spendwall_proxy::CountConfig::default_client(),
        usage_base: cfg
            .providers
            .anthropic
            .usage_base
            .clone()
            .unwrap_or_else(|| "https://api.anthropic.com".into()),
        timeout: std::time::Duration::from_millis(50),
        api_key: std::env::var("ANTHROPIC_API_KEY").unwrap_or_default(),
    };
    // Construct the alerts dispatcher from the optional Slack + email transports.
    // A daemon with neither configured ends up with an empty `transports` vec —
    // alerts still fire (the spawn-detached path runs) but deliver to no one.
    // Misconfigured email (e.g., empty recipient list) is logged-and-skipped, so
    // a partial config never blocks startup.
    let mut transports: Vec<Arc<dyn spendwall_alerts::Transport>> = Vec::new();
    if let Some(url) = cfg.alerts.slack_webhook.as_ref() {
        transports.push(Arc::new(spendwall_alerts::SlackTransport::new(url.clone())));
    }
    if let Some(email_cfg) = cfg.alerts.email.as_ref() {
        match spendwall_alerts::EmailTransport::new(email_alert_to_alerts(email_cfg.clone())) {
            Ok(t) => transports.push(Arc::new(t)),
            Err(e) => {
                tracing::warn!(error = %e, "alerts: invalid email config, skipping email transport")
            }
        }
    }
    if let Some(url) = cfg.alerts.webhook_url.as_ref() {
        let headers = cfg.alerts.webhook_headers.clone().unwrap_or_default();
        transports.push(Arc::new(spendwall_alerts::WebhookTransport::new(url.clone(), headers)));
    }
    let alerts = Arc::new(spendwall_alerts::AlertDispatcher::new(
        transports,
        pool.clone(),
        spendwall_alerts::DispatcherConfig::default(),
    ));

    // Spend-anomaly background tick: recomputes baselines + runs daily-spend
    // detection every `cfg.anomaly.tick_interval_secs`. Spawned here (rather than
    // next to the expirer) because it needs the alerts dispatcher and panel event
    // sender, which are only constructed above. A disabled detector makes
    // `run_tick` a cheap no-op, so the loop runs harmlessly when anomaly is off.
    let anomaly_cancel = tokio_util::sync::CancellationToken::new();
    let anomaly_handle = {
        let pool = pool.clone();
        let detector = anomaly.clone();
        let alerts = alerts.clone();
        let events = panel_events.clone();
        let c = anomaly_cancel.clone();
        let interval = std::time::Duration::from_secs(cfg.anomaly.tick_interval_secs.max(1));
        tokio::spawn(async move {
            crate::anomaly_tick::anomaly_loop(pool, detector, alerts, events, interval, c).await;
        })
    };

    let proxy_state = spendwall_proxy::ProxyState {
        policy: policy.clone(),
        audit_tx: Arc::new(audit_tx.sender()),
        kill_switch: panel_kill_switch.clone(),
        pricing: pricing_handle.clone(),
        upstream_openai: cfg.providers.openai.upstream_base.clone(),
        upstream_anthropic: cfg.providers.anthropic.upstream_base.clone(),
        events: panel_events.clone(),
        pool: pool.clone(),
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer,
        anthropic_count_cfg,
        alerts: alerts.clone(),
        anomaly: anomaly.clone(),
        fail_open_on_policy_unavailable: cfg.fail_open.proxy_on_policy_unavailable,
        gateway: gateway.clone(),
        // Tier 2: same agent→team resolver the audit writer uses at ingest, so
        // the proxy's team-aware cap check and the recorded event agree on team.
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        rate_limiter: rl_limiter.clone(),
    };
    let proxy_app = spendwall_proxy::build_router(proxy_state);
    let proxy_make_svc = proxy_app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let proxy_server = axum::serve(proxy_listener, proxy_make_svc);
    let proxy_handle = tokio::spawn(async move {
        let _ = proxy_server.await;
    });
    tracing::info!("proxy listening on {proxy_bound}");

    // ---- sdk_api UDS listener -----------------------------------------------
    // Self-init: generate a fresh bearer if none exists (the daemon's headless,
    // non-interactive bootstrap). The UDS still REQUIRES a bearer — we
    // auto-generate one in a 0600 file rather than refuse to start. No-op when a
    // bearer is already present (managed/pre-provisioned auth.toml).
    // `auth_path` was already defined above when loading the session secret.
    let bearers = crate::auth_init::load_or_create_bearers(&auth_path)
        .with_context(|| format!("failed to load/create bearer tokens in {}", auth_path.display()))?;
    let bearer_for_status = bearers.first().cloned().unwrap_or_default();
    // Build the live virtual-key store from the same auth.toml the self-init
    // just ensured has a bearer. It carries legacy `[bearer] tokens` (anonymous)
    // plus any `[[key]]` records with scope/budget/expiry. Held behind a
    // hot-swappable handle so VK4's CRUD/AuthWatcher can replace it in place.
    let key_store = spendwall_auth::KeyStore::load_from_path(&auth_path)
        .with_context(|| format!("failed to load virtual keys from {}", auth_path.display()))?;
    let key_handle = spendwall_auth::new_handle(key_store);
    // Hot-reload auth.toml on edit: swap the live key store (scope/expiry/revoke/
    // new-key auth) and re-push per-key budget caps. Best-effort, like CapsWatcher.
    let _auth_watcher =
        crate::auth_watcher::AuthWatcher::start(auth_path.clone(), key_handle.clone(), policy.clone()).ok();
    // Resolve the configured UDS path. Tilde-expand first; if the result is
    // still relative, anchor it under `dir` (the --config-dir) so a daemon
    // started against a non-default dir doesn't accidentally collide with
    // another instance on `~/.spendwall/spendwall.sock`. Absolute paths
    // (including tilde-expanded ones) keep their explicit semantics, so
    // operators with `~/.spendwall/spendwall.sock` already in config.toml
    // see no behavior change.
    #[cfg(windows)]
    let sdk_socket_path = {
        // Windows: the daemon binds a named pipe — there is no filesystem path
        // to anchor or create. Resolve the pipe name (verbatim for a
        // `\\.\pipe\…` name, else per-dir synthetic) the CLI/SDK also compute.
        std::path::PathBuf::from(spendwall_core::winsec::pipe_name_for(&cfg.listeners.sdk_uds.path, &dir))
    };
    #[cfg(unix)]
    let sdk_socket_path = {
        let expanded = shellexpand::tilde(&cfg.listeners.sdk_uds.path).into_owned();
        let candidate = std::path::Path::new(&expanded);
        let p = if candidate.is_absolute() { candidate.to_path_buf() } else { dir.join(candidate) };
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        p
    };
    let sdk_state = spendwall_sdk_api::routes::SdkApiState {
        policy: policy.clone(),
        audit_tx: Arc::new(audit_tx.sender()),
        bearer: key_handle,
        pricing: pricing_handle.clone(),
        stripe_secret,
        stripe_tx,
        fail_open_on_policy_unavailable: cfg.fail_open.sdk_on_daemon_unavailable,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), cfg.auth.session_ttl_secs),
        min_password_len: cfg.auth.min_password_len,
        pool: pool.clone(),
        events: panel_events.clone(),
        alerts: alerts.clone(),
        anomaly: anomaly.clone(),
        rate_limiter: rl_limiter.clone(),
    };
    let sdk_app = spendwall_sdk_api::build_router(sdk_state);
    let sdk_cancel = tokio_util::sync::CancellationToken::new();
    let sdk_cancel_for_task = sdk_cancel.clone();
    let sdk_socket_path_for_task = sdk_socket_path.clone();
    let label_overrides = std::sync::Arc::new(load_label_overrides(&dir));
    let sdk_handle = tokio::spawn(async move {
        let _ = spendwall_sdk_api::serve_uds(
            sdk_socket_path_for_task,
            sdk_app,
            label_overrides,
            sdk_cancel_for_task,
        )
        .await;
    });
    tracing::info!("sdk_api UDS listening on {}", sdk_socket_path.display());

    // ---- optional MCP-over-HTTP (SSE) listener -------------------------------
    // Gated by config (default off). Hosts the same MCP tools as the stdio
    // server, connecting to our own sdk_api UDS with the daemon bearer.
    // SECURITY: rmcp 0.1.5's SSE server has no inbound auth, so a non-loopback
    // bind exposes an UNAUTHENTICATED MCP surface (incl. request_preapproval) —
    // warn loudly; operators must front it with an authenticating proxy. The
    // agent_id is a fixed label because the HTTP surface is multi-client (the
    // read tools ignore agent_id; preapproval attributes to this label).
    if cfg.listeners.mcp_http.enabled {
        let mcp_bind: SocketAddr =
            format!("{}:{}", cfg.listeners.mcp_http.bind, cfg.listeners.mcp_http.port).parse()?;
        if !mcp_bind.ip().is_loopback() {
            tracing::warn!(
                "mcp_http bound to non-loopback {mcp_bind}: the SSE MCP surface is UNAUTHENTICATED \
                 (rmcp has no inbound auth hook) — front it with an authenticating reverse proxy or \
                 bind to loopback"
            );
        }
        let mcp_uds = sdk_socket_path.clone();
        let mcp_bearer = bearer_for_status.clone();
        tokio::spawn(async move {
            if let Err(e) =
                spendwall_mcp::server::run_http(mcp_bind, mcp_uds, mcp_bearer, "mcp-http".to_string()).await
            {
                tracing::error!("mcp_http server exited: {e}");
            }
        });
        tracing::info!("mcp_http (SSE) listening on {mcp_bind}");
    }

    // ---- optional Prometheus /metrics listener -------------------------------
    // Default off, loopback. SECURITY: Prometheus scrape can't authenticate, so
    // a non-loopback bind exposes the (content-free) metrics unauthenticated.
    if cfg.listeners.metrics.enabled {
        if let Some(handle) = metrics_handle.clone() {
            let metrics_bind: SocketAddr =
                format!("{}:{}", cfg.listeners.metrics.bind, cfg.listeners.metrics.port).parse()?;
            if !metrics_bind.ip().is_loopback() {
                tracing::warn!(
                    "metrics bound to non-loopback {metrics_bind}: the Prometheus /metrics scrape is \
                     UNAUTHENTICATED — front it with an authenticating reverse proxy or bind to loopback"
                );
            }
            tokio::spawn(async move {
                if let Err(e) = crate::metrics_endpoint::serve(metrics_bind, handle).await {
                    tracing::error!("metrics server exited: {e}");
                }
            });
            tracing::info!("metrics (prometheus) listening on {metrics_bind}");
        }
    }

    // ---- daemon.json status file --------------------------------------------
    // Written so `spendwall status` / `doctor` can discover the live ports +
    // socket path without re-reading config.toml. Best-effort: write failures
    // are logged but don't abort startup (mostly affects sandboxed test dirs).
    let daemon_json = serde_json::json!({
        "status": "online",
        "panel_port": panel_bound.port(),
        "proxy_port": proxy_bound.port(),
        "uds_path": sdk_socket_path.to_string_lossy(),
        "auth_path": auth_path.to_string_lossy(),
        "bearer": bearer_for_status,
        "pid": std::process::id(),
    });
    let daemon_json_path = dir.join("daemon.json");
    if let Err(err) = std::fs::write(&daemon_json_path, daemon_json.to_string()) {
        tracing::warn!("failed to write {}: {err}", daemon_json_path.display());
    }

    if install_signal_handler {
        let t = shutdown.clone();
        tokio::spawn(async move {
            wait_for_signal(t).await;
        });
    }

    shutdown.wait_cancelled().await;
    tracing::info!("shutdown initiated; draining");

    // Shutdown order matters: the proxy and SDK API are the only crates that
    // enqueue audit events on the live channel. We must:
    //   1. Stop the proxy first (drops in-flight upstream calls; clients retry).
    //   2. Cancel + drain the SDK API (graceful so /v1/spend/observe events
    //      that are mid-handle still get queued).
    //   3. Stop the expirer (independent of audit, but cancel before drop).
    //   4. Stop the panel server (user-visible surface; aborting last is OK).
    //   5. Drop the audit_tx so the writer sees the channel close and drains.
    //   6. Await the audit writer so all queued events flush to SQLite.
    proxy_handle.abort();
    let _ = proxy_handle.await; // ensure ProxyState (incl. audit Arc) is dropped
    sdk_cancel.cancel();
    let _ = sdk_handle.await;
    expirer_cancel.cancel();
    let _ = expirer_handle.await;
    anomaly_cancel.cancel();
    let _ = anomaly_handle.await;
    reconcile_cancel.cancel();
    let _ = reconcile_handle.await;
    server_handle.abort();
    let _ = server_handle.await;
    drop(audit_tx);
    let _ = audit_writer_handle.await;

    // Best-effort cleanup of the status file; ignore errors (file may be
    // gone, or the dir may have been removed by a teardown ahead of us).
    let _ = std::fs::remove_file(&daemon_json_path);

    Ok(())
}

/// Loads `<dir>/labels.toml` as a flat exec-path-substring → label table.
/// Missing file → empty map (curated table still resolves common apps).
/// Parse errors → warn + empty map; we never want a malformed override
/// file to crash the daemon. Substring matches are case-sensitive and
/// evaluated *before* the curated table — see `core::peer::resolve_label`.
///
/// Format:
/// ```toml
/// "/Applications/MyAgent.app/Contents/MacOS/MyAgent" = "My Agent"
/// "node-mcp-server" = "MCP server (custom)"
/// ```
fn load_label_overrides(dir: &Path) -> std::collections::HashMap<String, String> {
    let path = dir.join("labels.toml");
    if !path.exists() {
        return std::collections::HashMap::new();
    }
    let body = match std::fs::read_to_string(&path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "labels.toml unreadable; ignoring");
            return std::collections::HashMap::new();
        }
    };
    match toml::from_str::<std::collections::HashMap<String, String>>(&body) {
        Ok(m) => {
            tracing::info!(count = m.len(), path = %path.display(), "loaded label overrides");
            m
        }
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "labels.toml parse error; ignoring");
            std::collections::HashMap::new()
        }
    }
}

/// Convert the daemon-side `EmailAlertConfig` into the alerts crate's
/// `EmailConfig`. Field-for-field; lives here (not as a `From` impl) because
/// `spendwall-config` does not depend on `spendwall-alerts`.
fn email_alert_to_alerts(c: spendwall_config::EmailAlertConfig) -> spendwall_alerts::EmailConfig {
    spendwall_alerts::EmailConfig {
        from: c.from,
        to: c.to,
        smtp_host: c.smtp_host,
        smtp_port: c.smtp_port,
        smtp_user: c.smtp_user,
        smtp_pass: c.smtp_pass,
    }
}
