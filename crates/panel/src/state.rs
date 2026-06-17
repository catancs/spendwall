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
    pub users: spendwall_auth::UserStore,
    pub sessions: spendwall_auth::SessionStore,
    pub rate_limiter: Arc<spendwall_auth::ratelimit::RateLimiter>,
    pub session_secret: Arc<Vec<u8>>,
    pub bootstrap: Arc<crate::bootstrap::BootstrapToken>,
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
        std::mem::forget(dir);
        let users = spendwall_auth::UserStore::new(pool.clone());
        let sessions = spendwall_auth::SessionStore::new(pool.clone(), 86400);
        Self {
            config: ConfigHandle::new(Config::default()),
            policy: PolicyEngine::spawn(PolicyState::default()),
            audit: AuditQuery::new(pool),
            events: PanelEventSender::new(),
            csrf: Arc::new(crate::auth::CsrfStore::new(3600)),
            kill_switch: KillSwitchMap::new(),
            caps_path,
            users,
            sessions,
            rate_limiter: Arc::new(spendwall_auth::ratelimit::RateLimiter::new(5, 900)),
            session_secret: Arc::new(vec![0u8; 32]),
            bootstrap: Arc::new(crate::bootstrap::BootstrapToken::new(None, None)),
        }
    }
}
