use crate::shutdown::{wait_for_signal, ShutdownToken};
use anyhow::{Context, Result};
use spendwall_audit::migrations::run_migrations;
use spendwall_audit::{open_pool, AuditQuery, AuditWriter};
use spendwall_config::watcher::PricingWatcher;
use spendwall_config::{Config, ConfigHandle, ConfigWatcher, PricingHandle};
use spendwall_panel::{build_router, AppState, CsrfStore, PanelEventSender};
use spendwall_policy::kill_switch::KillSwitchMap;
use spendwall_policy::{types::PolicyState, PolicyEngine};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

pub async fn run(dir: PathBuf) -> Result<()> {
    run_until(dir, ShutdownToken::new(), true, None).await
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
    if let Some(p) = panel_port_override {
        cfg.listeners.panel.port = p;
    }
    let cfg_handle = ConfigHandle::new(cfg.clone());
    let _watcher = ConfigWatcher::start(cfg_path, cfg_handle.clone()).ok();

    let pricing_path = dir.join("pricing.toml");
    let pricing_initial = if pricing_path.exists() {
        spendwall_config::schema::PricingTable::load_from_path(&pricing_path).unwrap_or_default()
    } else {
        spendwall_config::schema::PricingTable::default()
    };
    let _pricing_handle = PricingHandle::new(pricing_initial);
    let _pricing_watcher = PricingWatcher::start(pricing_path, _pricing_handle.clone()).ok();

    let db = dir.join("spendwall.db");
    let pool = open_pool(&db).await?;
    run_migrations(&pool).await?;
    let (audit_writer_handle, audit_tx) = AuditWriter::spawn(pool.clone(), 4096);

    // Background sweep that times-out stale pending approvals every 30s.
    let expirer_cancel = tokio_util::sync::CancellationToken::new();
    let expirer_handle = {
        let pool = pool.clone();
        let c = expirer_cancel.clone();
        tokio::spawn(async move {
            crate::expirer::expirer_loop(pool, std::time::Duration::from_secs(30), c).await;
        })
    };

    let policy = PolicyEngine::spawn(PolicyState::default());

    let state = AppState {
        config: cfg_handle.clone(),
        policy: policy.clone(),
        audit: AuditQuery::new(pool.clone()),
        events: PanelEventSender::new(),
        csrf: Arc::new(CsrfStore::new(cfg.listeners.panel.csrf_ttl_secs)),
        kill_switch: KillSwitchMap::new(),
    };
    let app = build_router(state);
    let addr: SocketAddr = format!("{}:{}", cfg.listeners.panel.bind, cfg.listeners.panel.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr().unwrap_or(addr);
    tracing::info!("panel listening on {bound}");
    let make_svc = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let server = axum::serve(listener, make_svc);
    let server_handle = tokio::spawn(async move {
        let _ = server.await;
    });

    if install_signal_handler {
        let t = shutdown.clone();
        tokio::spawn(async move {
            wait_for_signal(t).await;
        });
    }

    shutdown.wait_cancelled().await;
    tracing::info!("shutdown initiated; draining");
    server_handle.abort();
    expirer_cancel.cancel();
    let _ = expirer_handle.await;
    drop(audit_tx);
    let _ = audit_writer_handle.await;
    Ok(())
}
