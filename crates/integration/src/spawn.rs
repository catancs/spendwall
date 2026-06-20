use anyhow::Result;
use spendwall_audit::migrations::run_migrations;
use spendwall_audit::{open_pool, AuditQuery, AuditWriter};
use spendwall_auth::{SessionStore, TeamStore, UserStore};
use spendwall_config::schema::{ModelPrice, PricingTable};
use spendwall_config::{Config, ConfigHandle, PricingHandle};
use spendwall_panel::{build_router, AppState, BootstrapToken, CsrfStore, KillSwitchMap, PanelEventSender};
use spendwall_policy::PolicyEngine;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Generate a fresh `swk_<base64url-no-pad>` bearer token. Mirrors the daemon's
/// `auth_init::fresh_bearer_token` but inlined here to avoid pulling the
/// daemon binary crate as a dep of integration tests.
fn fresh_bearer_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    let b64 = data_encoding::BASE64URL_NOPAD.encode(&bytes);
    format!("swk_{b64}")
}

/// Knobs for `TestDaemon::start_with`. `Default` reproduces `start()`.
#[derive(Default, Clone)]
pub struct DaemonOpts {
    /// CIDRs the panel trusts as reverse proxies.
    pub trusted_proxies: Vec<String>,
    /// Bootstrap token to install (None = no gate, loopback-style dev).
    pub bootstrap_token: Option<String>,
    /// Caps loaded into the policy engine (empty = no caps, as before).
    pub caps: Vec<spendwall_policy::types::Cap>,
}

pub struct TestDaemon {
    pub addr: SocketAddr,
    pub proxy_addr: SocketAddr,
    pub uds_path: PathBuf,
    pub bearer: String,
    pub state: AppState,
    pub pool: spendwall_audit::AuditPool,
    panel_server: JoinHandle<()>,
    proxy_server: JoinHandle<()>,
    sdk_server: JoinHandle<()>,
    sdk_cancel: CancellationToken,
    _dir: TempDir,
}

impl TestDaemon {
    pub async fn start() -> Result<Self> {
        Self::start_with(DaemonOpts::default()).await
    }

    pub async fn start_with(opts: DaemonOpts) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let pool = open_pool(&dir.path().join("test.db")).await?;
        run_migrations(&pool).await?;
        let (_aw, audit_handle) = AuditWriter::spawn(pool.clone(), 1024);
        let audit_tx = audit_handle.sender();

        let mut cfg = Config::default();
        cfg.listeners.panel.port = 0;
        cfg.listeners.proxy.port = 0;
        cfg.listeners.panel.trusted_proxies = opts.trusted_proxies.clone();
        // Mimic a network-exposed deployment: when trusted proxies are
        // configured the panel is not loopback-only, so bound_loopback()
        // returns false → AuthState::Setup instead of Open for a no-user DB.
        if !opts.trusted_proxies.is_empty() {
            cfg.listeners.panel.bind = "0.0.0.0".into();
        }
        let cfg_handle = ConfigHandle::new(cfg.clone());

        let policy = PolicyEngine::spawn(spendwall_policy::types::PolicyState {
            caps: opts.caps.clone(),
            kill_switch_global: false,
        });
        let kill_switch = KillSwitchMap::new();

        let state = AppState {
            config: cfg_handle,
            policy: policy.clone(),
            audit: AuditQuery::new(pool.clone()),
            events: PanelEventSender::new(),
            csrf: Arc::new(CsrfStore::new(3600)),
            kill_switch: kill_switch.clone(),
            // Per-daemon caps file inside this test's tempdir. (Previously a
            // process-shared `sw-int-caps-{pid}.toml`, which let caps tests
            // running in parallel clobber each other's caps.toml — now that caps
            // are team-scoped and panel tests read/write this file, isolation per
            // TestDaemon is required for deterministic results.)
            caps_path: Arc::new(dir.path().join("caps.toml")),
            ratelimits_path: Arc::new(dir.path().join("ratelimits.toml")),
            config_path: Arc::new(dir.path().join("config.toml")),
            labels_path: Arc::new(dir.path().join("labels.toml")),
            auth_path: Arc::new(dir.path().join("auth.toml")),
            users: UserStore::new(pool.clone()),
            teams: TeamStore::new(pool.clone()),
            sessions: SessionStore::new(pool.clone(), 86400),
            rate_limiter: Arc::new(spendwall_auth::ratelimit::RateLimiter::new(5, 900)),
            session_secret: Arc::new(vec![0u8; 32]),
            bootstrap: Arc::new(BootstrapToken::new(opts.bootstrap_token.clone(), None)),
            gateway: Arc::new(spendwall_gateway::GatewayState::from_config(
                spendwall_gateway::GatewayConfig::default(),
            )),
            gateway_toml_path: dir.path().join("gateway.toml"),
            oidc_flows: Arc::new(spendwall_panel::oidc::OidcFlowStore::new(600)),
        };

        // Panel.
        let panel_app = build_router(state.clone());
        let panel_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = panel_listener.local_addr()?;
        let panel_make_svc = panel_app.into_make_service_with_connect_info::<std::net::SocketAddr>();
        let panel_server = tokio::spawn(async move {
            let _ = axum::serve(panel_listener, panel_make_svc).await;
        });

        // Proxy.
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let proxy_addr = proxy_listener.local_addr()?;
        // Seed a non-empty pricing table so tests get non-zero estimated cost
        // and the policy actor can actually exceed a tight cap. Empty pricing
        // would yield 0 cents and Block(limit_cents=1) would not trigger.
        // Shared between proxy state and SDK state so the MCP `estimate_cost`
        // tool sees the same prices the proxy uses.
        let pricing = PricingHandle::new(PricingTable {
            models: vec![
                ModelPrice {
                    provider: "anthropic".into(),
                    name: "claude-3-5-sonnet-20241022".into(),
                    input_cents_per_1m: 300,
                    output_cents_per_1m: 1500,
                },
                ModelPrice {
                    provider: "openai".into(),
                    name: "gpt-4o".into(),
                    input_cents_per_1m: 250,
                    output_cents_per_1m: 1000,
                },
            ],
        });
        let proxy_state = spendwall_proxy::server::ProxyState {
            policy: policy.clone(),
            audit_tx: Arc::new(audit_tx.clone()),
            kill_switch: kill_switch.clone(),
            pricing: pricing.clone(),
            // Unreachable upstreams by default — tests that don't override caps
            // will get connection-refused 502s. Tests injecting Block caps short
            // circuit before reaching upstream.
            upstream_openai: "http://127.0.0.1:1".into(),
            upstream_anthropic: "http://127.0.0.1:1".into(),
            events: state.events.clone(),
            pool: pool.clone(),
            // Short approval TTL keeps timeout-branch tests fast.
            approval_ttl: std::time::Duration::from_millis(500),
            tokenizer: spendwall_config::TokenizerHandle::default(),
            anthropic_count_cfg: spendwall_proxy::CountConfig {
                client: spendwall_proxy::CountConfig::default_client(),
                usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
                timeout: std::time::Duration::from_millis(10),
                api_key: "sk-fake".into(),
            },
            // No transports → alerts fire (spawn-detached) but deliver to no one,
            // so integration tests stay hermetic without mocking Slack/SMTP.
            alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
                Vec::new(),
                pool.clone(),
                spendwall_alerts::DispatcherConfig::default(),
            )),
            anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
                spendwall_anomaly::AnomalyCfg::from_parts(
                    false,
                    0.3,
                    3.0,
                    20,
                    std::time::Duration::from_secs(3600),
                ),
            )),
            fail_open_on_policy_unavailable: true,
            // Inert gateway (no pools) → every request takes the legacy
            // single-upstream path, so existing integration tests are unaffected.
            gateway: std::sync::Arc::new(spendwall_gateway::GatewayState::from_config(
                spendwall_gateway::GatewayConfig::default(),
            )),
            // Tier 2: same agent→team resolver the audit writer uses at ingest.
            // A tiny TTL keeps the proxy check fresh against assignments the test
            // writes mid-run (vs the 5s production default) without flaking.
            team_resolver: spendwall_audit::AgentTeamResolver::with_ttl(
                pool.clone(),
                std::time::Duration::from_millis(50),
            ),
            // No rate limits in integration spawn — the limiter is a no-op.
            rate_limiter: Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
        };
        let proxy_app = spendwall_proxy::build_router(proxy_state);
        let proxy_make = proxy_app.into_make_service_with_connect_info::<std::net::SocketAddr>();
        let proxy_server = tokio::spawn(async move {
            let _ = axum::serve(proxy_listener, proxy_make).await;
        });

        // SDK UDS.
        let uds_path = dir.path().join("sdk.sock");
        let bearer = fresh_bearer_token();
        let (stripe_tx, _stripe_rx) = tokio::sync::mpsc::channel(64);
        let sdk_state = spendwall_sdk_api::routes::SdkApiState {
            policy: policy.clone(),
            audit_tx: Arc::new(audit_tx),
            bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens([bearer.clone()])),
            pricing: pricing.clone(),
            stripe_secret: String::new(),
            stripe_tx,
            fail_open_on_policy_unavailable: true,
            users: UserStore::new(pool.clone()),
            sessions: SessionStore::new(pool.clone(), 86400),
            min_password_len: 12,
            pool: pool.clone(),
            events: state.events.clone(),
            // No transports → approval alerts fire (spawn-detached) but deliver
            // to no one, keeping integration tests hermetic.
            alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
                Vec::new(),
                pool.clone(),
                spendwall_alerts::DispatcherConfig::default(),
            )),
            anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
                spendwall_anomaly::AnomalyCfg::from_parts(
                    false,
                    0.3,
                    3.0,
                    20,
                    std::time::Duration::from_secs(3600),
                ),
            )),
            rate_limiter: Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
        };
        let sdk_app = spendwall_sdk_api::build_router(sdk_state);
        let sdk_cancel = CancellationToken::new();
        let sdk_path_for_task = uds_path.clone();
        let sdk_cancel_for_task = sdk_cancel.clone();
        let sdk_server = tokio::spawn(async move {
            let _ = spendwall_sdk_api::serve_uds(
                sdk_path_for_task,
                sdk_app,
                std::sync::Arc::new(std::collections::HashMap::new()),
                sdk_cancel_for_task,
            )
            .await;
        });
        // Wait briefly for the socket to appear.
        for _ in 0..50 {
            if uds_path.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        Ok(Self {
            addr,
            proxy_addr,
            uds_path,
            bearer,
            state,
            pool,
            panel_server,
            proxy_server,
            sdk_server,
            sdk_cancel,
            _dir: dir,
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Path to the SDK API Unix domain socket (for SDK/MCP-style callers).
    pub fn sdk_socket(&self) -> &std::path::Path {
        &self.uds_path
    }

    /// A bearer token accepted by the SDK API.
    pub fn bearer(&self) -> &str {
        &self.bearer
    }

    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.proxy_addr)
    }

    pub async fn shutdown(self) {
        self.panel_server.abort();
        self.proxy_server.abort();
        self.sdk_cancel.cancel();
        let _ = self.sdk_server.await;
    }
}
