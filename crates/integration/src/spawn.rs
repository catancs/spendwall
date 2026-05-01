use anyhow::Result;
use spendwall_audit::migrations::run_migrations;
use spendwall_audit::{open_pool, AuditQuery, AuditWriter};
use spendwall_config::{Config, ConfigHandle};
use spendwall_panel::{build_router, AppState, CsrfStore, PanelEventSender};
use spendwall_policy::kill_switch::KillSwitchMap;
use spendwall_policy::{types::PolicyState, PolicyEngine};
use std::net::SocketAddr;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::task::JoinHandle;

pub struct TestDaemon {
    pub addr: SocketAddr,
    pub state: AppState,
    server: JoinHandle<()>,
    _dir: TempDir,
}

impl TestDaemon {
    pub async fn start() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let pool = open_pool(&dir.path().join("test.db")).await?;
        run_migrations(&pool).await?;
        let (_aw, _atx) = AuditWriter::spawn(pool.clone(), 1024);

        let mut cfg = Config::default();
        cfg.listeners.panel.port = 0;
        let cfg_handle = ConfigHandle::new(cfg.clone());

        let state = AppState {
            config: cfg_handle,
            policy: PolicyEngine::spawn(PolicyState::default()),
            audit: AuditQuery::new(pool),
            events: PanelEventSender::new(),
            csrf: Arc::new(CsrfStore::new(3600)),
            kill_switch: KillSwitchMap::new(),
        };

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let make_svc = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, make_svc).await;
        });

        Ok(Self { addr, state, server, _dir: dir })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub async fn shutdown(self) {
        self.server.abort();
        let _ = self.server.await;
    }
}
