use axum::routing::{get, post};
use axum::Router;
use spendwall_audit::AuditEventTx;
use spendwall_config::PricingHandle;
use spendwall_panel::PanelEventSender;
use spendwall_policy::{kill_switch::KillSwitchMap, PolicyEngine};
use sqlx::SqlitePool;
use std::sync::Arc;

#[derive(Clone)]
pub struct ProxyState {
    pub policy: PolicyEngine,
    pub audit_tx: Arc<AuditEventTx>,
    pub kill_switch: KillSwitchMap,
    pub pricing: PricingHandle,
    pub upstream_openai: String,
    pub upstream_anthropic: String,
    pub events: PanelEventSender,
    /// Pool used by Phase 4 approval-hold path; included now to avoid changing
    /// the struct shape mid-phase.
    pub pool: SqlitePool,
    /// How long the proxy holds a request waiting for human approval before
    /// returning `HoldOutcome::Timeout`. Defaults to 300 seconds in production;
    /// tests override this to validate the timeout branch quickly.
    pub approval_ttl: std::time::Duration,
    /// Lazy-loaded tiktoken encoders for OpenAI token counting.
    pub tokenizer: spendwall_config::TokenizerHandle,
    /// Config for Anthropic's /v1/messages/count_tokens pre-flight call.
    pub anthropic_count_cfg: crate::anthropic_count::CountConfig,
    /// Alerts dispatcher — fires Slack/email notifications on policy decisions
    /// (`CapBlocked`, `CapAlert`, `ApprovalRequested`). Cloned per-request and
    /// dispatched in a detached `tokio::spawn` so a slow webhook never blocks
    /// the proxy response path.
    pub alerts: std::sync::Arc<spendwall_alerts::AlertDispatcher>,
    /// Spend-anomaly detector — advisory only. Holds the in-memory baseline
    /// cache; the inline per-event check (T71) reads it, the background tick
    /// (`anomaly_tick`) recomputes it. A disabled detector (`enabled: false`)
    /// is a no-op so this field is always present regardless of config.
    pub anomaly: std::sync::Arc<spendwall_anomaly::AnomalyDetector>,
    /// What to do when `policy.evaluate` returns an error (the policy
    /// engine actor is unreachable or in an error state). `true` = allow
    /// the request through with no caps applied (default — preserves
    /// availability of the user's app at the cost of brief cap-bypass on
    /// crash). `false` = return 503; an unevaluated request is treated as
    /// denied. Sourced from `[fail_open] proxy_on_policy_unavailable`.
    pub fail_open_on_policy_unavailable: bool,
    /// The multi-provider gateway. **Inert by default**: a `GatewayState`
    /// built from an empty/default `GatewayConfig` returns `Route::Default`
    /// for every request, so `serve()` falls through to the existing
    /// single-upstream path with byte-identical behavior. When `gateway.toml`
    /// defines pools + rules, matching requests are routed/load-balanced/
    /// failed-over and (opt-in) cache-served through this state's shared
    /// pooled `reqwest::Client`. Shared (`Arc`) with the panel's
    /// `/api/gateway` routes, which read pool health and hot-swap config.
    pub gateway: std::sync::Arc<spendwall_gateway::GatewayState>,
    /// Resolves a proxy request's team from `agent_assignments[agent_id]`
    /// (Tier 2). The proxy carries no key identity, only an `agent_id`, so this
    /// is how its spend is attributed to a team — both for team-aware cap
    /// ENFORCEMENT (stamped onto `SpendRequest.team_id` before `evaluate`) and,
    /// at ingest, for the spend_event's `team_id`. It is the SAME type the audit
    /// writer uses, sharing one TTL-cached agent→team map, so the pre-spend
    /// check and the recorded event never disagree on team (beyond the TTL).
    pub team_resolver: spendwall_audit::AgentTeamResolver,
    /// Request/token rate limiter (RPM/TPM), shared with the SDK API surface.
    /// Independent of the spend-caps engine: limits request COUNT and TOKEN
    /// count over a short sliding window. An empty rule set (no
    /// `ratelimits.toml`) is a no-op, so this is always present.
    pub rate_limiter: std::sync::Arc<spendwall_policy::RateLimiter>,
}

pub fn build_router(state: ProxyState) -> Router {
    Router::new()
        .route("/proxy/health", get(health))
        .route("/v1/messages", post(crate::anthropic::handle_messages))
        .route("/v1/chat/completions", post(crate::openai::handle_chat_completions))
        .route("/v1/responses", post(crate::openai::handle_responses))
        .route("/v1/completions", post(crate::openai::handle_completions))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}
