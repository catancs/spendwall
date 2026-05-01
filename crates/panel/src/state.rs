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
}

impl AppState {
    #[cfg(test)]
    pub async fn for_test() -> Self {
        use spendwall_config::Config;
        use spendwall_policy::types::PolicyState;
        let dir = tempfile::tempdir().unwrap();
        let pool = spendwall_audit::open_pool(&dir.path().join("test.db")).await.unwrap();
        spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
        std::mem::forget(dir);
        Self {
            config: ConfigHandle::new(Config::default()),
            policy: PolicyEngine::spawn(PolicyState::default()),
            audit: AuditQuery::new(pool),
            events: PanelEventSender::new(),
            csrf: Arc::new(crate::auth::CsrfStore::new(3600)),
            kill_switch: KillSwitchMap::new(),
        }
    }
}
