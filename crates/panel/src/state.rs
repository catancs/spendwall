use crate::ws::PanelEventSender;
use spendwall_audit::AuditQuery;
use spendwall_config::ConfigHandle;
use spendwall_policy::{kill_switch::KillSwitchMap, PolicyEngine};
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub config: ConfigHandle,
    pub policy: PolicyEngine,
    pub audit: AuditQuery,
    pub events: PanelEventSender,
    pub csrf: Arc<crate::auth::CsrfStore>,
    pub kill_switch: KillSwitchMap,
    /// Path to `caps.toml` — the caps CRUD routes read/write it (the daemon's
    /// `caps_watcher` hot-reloads the policy engine on change).
    pub caps_path: std::sync::Arc<std::path::PathBuf>,
    /// Path to `ratelimits.toml` — the read-only `/api/ratelimits` route loads
    /// it to render the Rate limits card. Read-only in the panel: rate-limit
    /// rules are edited on disk (the daemon's `ratelimits_watcher` hot-reloads
    /// the live limiter on change), mirroring how the limiter config is owned.
    pub ratelimits_path: std::sync::Arc<std::path::PathBuf>,
    /// Path to `config.toml` — the alerts routes read/write its `[alerts]`
    /// block (`config_write::set_alerts`); the daemon's `config_watcher`
    /// hot-reloads on change.
    pub config_path: std::sync::Arc<std::path::PathBuf>,
    /// Path to `labels.toml` — the labels routes read/write it
    /// (`config_write::set_labels`); a daemon restart picks up changes.
    pub labels_path: std::sync::Arc<std::path::PathBuf>,
    /// Path to `auth.toml` — the virtual-key CRUD routes read/write its
    /// `[[key]]` tables (`spendwall_auth::keys_write`); the daemon's
    /// `auth_watcher` hot-reloads the live `KeyHandle` and per-key budget caps
    /// on change (so, like caps, the routes never touch in-process state).
    pub auth_path: std::sync::Arc<std::path::PathBuf>,
    pub users: spendwall_auth::UserStore,
    /// Teams store (Tier 2 Phase 2A): backs `require_session`'s `team_ids`
    /// resolution, the `spend_scope` visibility filter, and the admin teams /
    /// membership / agent-assignment management endpoints.
    pub teams: spendwall_auth::TeamStore,
    pub sessions: spendwall_auth::SessionStore,
    pub rate_limiter: Arc<spendwall_auth::ratelimit::RateLimiter>,
    pub session_secret: Arc<Vec<u8>>,
    pub bootstrap: Arc<crate::bootstrap::BootstrapToken>,
    /// The live multi-provider gateway state — the `/api/gateway` routes read
    /// its config + pool health and validate/hot-swap a new config via
    /// `reload`. Shared with the proxy (which forwards through it).
    pub gateway: std::sync::Arc<spendwall_gateway::GatewayState>,
    /// Path to `gateway.toml` — the `PUT /api/gateway` route writes the
    /// reloaded config here (0600), mirroring how `caps_path` backs the caps
    /// routes; the daemon's gateway watcher picks the change up.
    pub gateway_toml_path: std::path::PathBuf,
    /// In-flight OIDC handshakes (state → PKCE verifier + nonce), short-TTL.
    /// Mirrors `csrf`. Empty/unused when SSO is disabled.
    pub oidc_flows: Arc<crate::oidc::OidcFlowStore>,
}

impl AppState {
    #[cfg(test)]
    pub async fn for_test() -> Self {
        use spendwall_config::Config;
        use spendwall_policy::types::PolicyState;
        let dir = tempfile::tempdir().unwrap();
        let pool = spendwall_audit::open_pool(&dir.path().join("test.db")).await.unwrap();
        spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
        let caps_path = std::sync::Arc::new(dir.path().join("caps.toml"));
        let ratelimits_path = std::sync::Arc::new(dir.path().join("ratelimits.toml"));
        let config_path = std::sync::Arc::new(dir.path().join("config.toml"));
        let labels_path = std::sync::Arc::new(dir.path().join("labels.toml"));
        let auth_path = std::sync::Arc::new(dir.path().join("auth.toml"));
        let gateway_toml_path = dir.path().join("gateway.toml");
        // The alerts routes read/write config.toml ON DISK, and `set_alerts`
        // validates by reparsing the WHOLE Config (every required section must
        // be present). So write a complete default config here; do NOT
        // pre-create labels.toml (absent file is a valid empty label map).
        std::fs::write(&*config_path, toml::to_string(&Config::default()).unwrap()).unwrap();
        std::mem::forget(dir);
        let users = spendwall_auth::UserStore::new(pool.clone());
        let teams = spendwall_auth::TeamStore::new(pool.clone());
        let sessions = spendwall_auth::SessionStore::new(pool.clone(), 86400);
        Self {
            config: ConfigHandle::new(Config::default()),
            policy: PolicyEngine::spawn(PolicyState::default()),
            audit: AuditQuery::new(pool),
            events: PanelEventSender::new(),
            csrf: Arc::new(crate::auth::CsrfStore::new(3600)),
            kill_switch: KillSwitchMap::new(),
            caps_path,
            ratelimits_path,
            config_path,
            labels_path,
            auth_path,
            users,
            teams,
            sessions,
            rate_limiter: Arc::new(spendwall_auth::ratelimit::RateLimiter::new(5, 900)),
            session_secret: Arc::new(vec![0u8; 32]),
            bootstrap: Arc::new(crate::bootstrap::BootstrapToken::new(None, None)),
            gateway: Arc::new(spendwall_gateway::GatewayState::from_config(
                spendwall_gateway::GatewayConfig::default(),
            )),
            gateway_toml_path,
            oidc_flows: Arc::new(crate::oidc::OidcFlowStore::new(600)),
        }
    }
}
