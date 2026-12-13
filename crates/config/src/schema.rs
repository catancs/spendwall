use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use spendwall_core::RedactionConfig;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("invalid: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub daemon: DaemonCfg,
    pub listeners: Listeners,
    pub providers: Providers,
    pub fail_open: FailOpen,
    pub reconciliation: Reconciliation,
    pub retention: Retention,
    #[serde(default)]
    pub tokenizer: TokenizerSection,
    #[serde(default)]
    pub alerts: AlertsConfig,
    #[serde(default)]
    pub anomaly: AnomalyDetectorCfg,
    /// Privacy redaction for tag values that get persisted to the audit
    /// DB. Default = no redaction (all tag values stored as-is). See
    /// `spendwall_core::RedactionConfig` for semantics.
    #[serde(default)]
    pub redaction: RedactionConfig,
    #[serde(default = "default_auth_cfg")]
    pub auth: AuthCfg,
    /// OpenTelemetry export configuration. Serde-defaulted so existing
    /// config.toml files without an `[observability]` block keep loading
    /// unchanged (and end up with OTel export disabled).
    #[serde(default)]
    pub observability: ObservabilityCfg,
}

/// Observability export configuration. Today this is just the OTel-GenAI
/// metric export switch; content-free operational metrics (token usage and
/// operation duration, attributed by provider/model only) are *recorded* at
/// the audit choke point unconditionally and only *exported* when an OTLP
/// endpoint is configured here. This mirrors the Prometheus "record always,
/// export conditionally" pattern.
///
/// SECURITY/PRIVACY: only bounded attributes (provider, model) are emitted —
/// never agent/key/request identifiers or any prompt/response content.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct ObservabilityCfg {
    /// OTLP metrics endpoint (e.g. `http://localhost:4318/v1/metrics` for an
    /// OTel Collector over HTTP/protobuf). `None` (the default) disables OTel
    /// export entirely — instruments are recorded into a global no-op meter
    /// and nothing leaves the process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otel_endpoint: Option<String>,
}

/// Outbound alerts configuration. Both transports are optional — a Spendwall
/// daemon with neither set is silently a no-op (alerts fire, the dispatcher
/// has zero transports, nothing is delivered). This is intentional: `info@…`
/// SMTP credentials and Slack webhooks are operator-supplied secrets.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct AlertsConfig {
    #[serde(default)]
    pub slack_webhook: Option<String>,
    #[serde(default)]
    pub email: Option<EmailAlertConfig>,
    /// Generic HTTP-webhook sink. When set, alerts are POSTed as JSON to this
    /// URL (PagerDuty/Discord/n8n/etc.). Operator-supplied secret/URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,
    /// Optional static headers (e.g. `Authorization`) attached to every webhook
    /// request. Empty/omitted = no extra headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_headers: Option<std::collections::HashMap<String, String>>,
}

/// Spend-anomaly detector tuning. All fields env-overridable. Defaults are
/// conservative so the detector is useful out of the box without false alarms.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnomalyDetectorCfg {
    pub enabled: bool,
    pub ewma_alpha: f64,
    pub sensitivity_k: f64,
    pub min_observations: u64,
    pub tick_interval_secs: u64,
    pub alert_cooldown_secs: u64,
}

impl Default for AnomalyDetectorCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            ewma_alpha: 0.3,
            sensitivity_k: 3.0,
            min_observations: 20,
            tick_interval_secs: 300,
            alert_cooldown_secs: 3600,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct EmailAlertConfig {
    pub from: String,
    pub to: Vec<String>,
    pub smtp_host: String,
    pub smtp_port: u16,
    #[serde(default)]
    pub smtp_user: Option<String>,
    #[serde(default)]
    pub smtp_pass: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DaemonCfg {
    pub data_dir: String,
    pub log_level: String,
    // `Option<String>` not `String`: omitted vs explicitly empty must be
    // distinguishable, and `if dsn.is_empty()` is a leaky pattern.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentry_dsn: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Listeners {
    pub panel: PanelCfg,
    pub proxy: ProxyCfg,
    pub sdk_uds: SdkUdsCfg,
    pub mcp_stdio: McpStdioCfg,
    pub mcp_http: McpHttpCfg,
    /// Prometheus `/metrics` exporter. Disabled by default; serde-defaulted so
    /// existing config.toml files without a `[listeners.metrics]` block keep
    /// loading unchanged and end up with the exporter off.
    #[serde(default)]
    pub metrics: MetricsCfg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    Auto,
    Open,
    Login,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PanelCfg {
    pub bind: String,
    pub port: u16,
    pub auth_mode: AuthMode,
    pub csrf_ttl_secs: u64,
    /// CIDR blocks whose members are trusted reverse proxies. Forwarded
    /// headers (`X-Forwarded-For`/`-Proto`) are honored ONLY when the real
    /// TCP peer is inside one of these. Empty = trust nothing. Validated at
    /// startup; a malformed CIDR aborts the daemon (fail-closed).
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
}

impl PanelCfg {
    /// Parse `trusted_proxies` into matchable CIDR nets. `validate()` has
    /// already guaranteed every entry parses, so bad entries are skipped here.
    pub fn trusted_nets(&self) -> Vec<ipnet::IpNet> {
        self.trusted_proxies.iter().filter_map(|s| s.parse().ok()).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthCfg {
    pub min_password_len: usize,
    pub session_ttl_secs: i64,
    pub login_rate_limit: RateLimitCfg,
    /// SSO via OIDC (Tier 2 §7). Serde-defaulted so existing `config.toml`
    /// files without an `[auth.oidc]` block keep loading and end up with SSO
    /// disabled. Coexists with password login — when `enabled`, the login
    /// screen offers an "Sign in with SSO" button in addition to passwords.
    #[serde(default)]
    pub oidc: OidcCfg,
}

/// OIDC (OpenID Connect) single-sign-on configuration (Tier 2 §7). All crypto
/// (discovery, JWKS, PKCE, ID-token validation) is handled by the
/// `openidconnect` crate; this struct only carries operator-supplied endpoints,
/// credentials, and the claim→role/team mapping.
///
/// SECRETS: `client_secret` follows the existing config posture (config file /
/// env, 0600). Treat it like any other operator secret.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OidcCfg {
    /// Master switch. When false the OIDC routes still exist but refuse to
    /// start a flow (404/disabled), and the SPA shows no SSO button.
    pub enabled: bool,
    /// IdP issuer URL, e.g. `https://accounts.google.com` or
    /// `https://<tenant>.okta.com`. Discovery appends
    /// `/.well-known/openid-configuration`.
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// The panel callback URL registered with the IdP, e.g.
    /// `https://panel.example.com/api/auth/oidc/callback`.
    pub redirect_url: String,
    /// Space-separated OAuth scopes. `groups` is non-standard but emitted by
    /// the named IdPs (Okta/Azure/Auth0) when configured; harmless if absent.
    pub scopes: String,
    /// ID-token claim carrying the user's groups (default `groups`). Mapped to
    /// role + team via the tables below.
    pub group_claim: String,
    /// Optional ID-token claim carrying a role directly (rarely used; the group
    /// mapping is the primary path). Empty = ignore.
    #[serde(default)]
    pub role_claim: String,
    /// group name → role. e.g. `spendwall-admins = "admin"`. A user in any
    /// group listed here gets the HIGHEST mapped role (admin > member > viewer).
    #[serde(default)]
    pub group_role_map: std::collections::HashMap<String, String>,
    /// group name → team name. e.g. `team-research = "research"`. Resolved into
    /// the user's desired team set; the actual membership write is deferred to
    /// the Tier 2 teams integration (table not present in this worktree).
    #[serde(default)]
    pub group_team_map: std::collections::HashMap<String, String>,
}

impl Default for OidcCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            issuer_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_url: String::new(),
            scopes: "openid email profile groups".into(),
            group_claim: "groups".into(),
            role_claim: String::new(),
            group_role_map: std::collections::HashMap::new(),
            group_team_map: std::collections::HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RateLimitCfg {
    pub attempts: usize,
    pub window_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProxyCfg {
    pub bind: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SdkUdsCfg {
    pub path: String,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpStdioCfg {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpHttpCfg {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
}

/// Prometheus `/metrics` exporter listener. Content-free operational metrics
/// only (counts/tokens/cost/latency). Mirrors `McpHttpCfg`'s `{enabled, bind,
/// port}` shape.
///
/// SECURITY: a Prometheus scrape endpoint cannot authenticate the scraper, so
/// the default bind is loopback (`127.0.0.1`). Exposing it on a non-loopback
/// address publishes operational metrics to anyone who can reach the port; the
/// daemon wiring warns when `bind` is non-loopback (mirroring the `mcp_http`
/// warning). Front it with an authenticating reverse proxy if you must expose
/// it off-host.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetricsCfg {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
}

impl Default for MetricsCfg {
    fn default() -> Self {
        // Off by default; loopback bind; 9090 is the conventional Prometheus
        // port. `enabled = false` means the port is never bound regardless.
        Self { enabled: false, bind: "127.0.0.1".into(), port: 9090 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Providers {
    pub openai: ProviderCfg,
    pub anthropic: ProviderCfg,
    pub stripe: StripeCfg,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProviderCfg {
    pub upstream_base: String,
    pub estimated_output_tokens_default: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_base: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StripeCfg {
    pub api_base: String,
    pub webhook_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenizerSection {
    #[serde(default)]
    pub cache_dir: PathBuf,
}

impl Default for TokenizerSection {
    fn default() -> Self {
        Self { cache_dir: PathBuf::from("~/.spendwall/tokenizers") }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FailOpen {
    pub proxy_on_policy_unavailable: bool,
    pub proxy_on_audit_unavailable: bool,
    pub sdk_on_daemon_unavailable: bool,
    pub mcp_on_policy_unavailable: bool,
    pub stripe_webhook_on_policy_unavailable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Reconciliation {
    pub interval_secs: u64,
    pub estimate_drift_alert_pct: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Retention {
    pub spend_events_keep_days: u32,
}

/// Default local-IPC endpoint. On Unix this is a relative socket filename
/// anchored under the config dir at bind time; on Windows it is the named pipe
/// the SDK/packaging layer expects (`\\.\pipe\spendwall`). `data_dir` keeps the
/// cross-platform `~/.spendwall` default — `shellexpand::tilde` resolves `~` via
/// `dirs::home_dir()`, which on Windows is `%USERPROFILE%` (independent of
/// `$HOME`), so it lands at `%USERPROFILE%\.spendwall`.
#[cfg(windows)]
fn default_sdk_uds_path() -> String {
    r"\\.\pipe\spendwall".to_string()
}
#[cfg(not(windows))]
fn default_sdk_uds_path() -> String {
    "spendwall.sock".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            daemon: DaemonCfg { data_dir: "~/.spendwall".into(), log_level: "info".into(), sentry_dsn: None },
            listeners: Listeners {
                panel: PanelCfg {
                    bind: "127.0.0.1".into(),
                    port: 4747,
                    auth_mode: AuthMode::Auto,
                    csrf_ttl_secs: 3600,
                    trusted_proxies: Vec::new(),
                },
                proxy: ProxyCfg { bind: "127.0.0.1".into(), port: 4748 },
                sdk_uds: SdkUdsCfg { path: default_sdk_uds_path(), mode: "0600".into() },
                mcp_stdio: McpStdioCfg { enabled: true },
                mcp_http: McpHttpCfg { enabled: false, bind: "127.0.0.1".into(), port: 4749 },
                metrics: MetricsCfg::default(),
            },
            providers: Providers {
                openai: ProviderCfg {
                    upstream_base: "https://api.openai.com".into(),
                    estimated_output_tokens_default: 512,
                    usage_base: Some("https://api.openai.com".into()),
                },
                anthropic: ProviderCfg {
                    upstream_base: "https://api.anthropic.com".into(),
                    estimated_output_tokens_default: 1024,
                    usage_base: Some("https://api.anthropic.com".into()),
                },
                stripe: StripeCfg {
                    api_base: "https://api.stripe.com".into(),
                    webhook_path: "/webhooks/stripe".into(),
                },
            },
            fail_open: FailOpen {
                proxy_on_policy_unavailable: true,
                proxy_on_audit_unavailable: true,
                sdk_on_daemon_unavailable: true,
                mcp_on_policy_unavailable: false,
                stripe_webhook_on_policy_unavailable: false,
            },
            reconciliation: Reconciliation { interval_secs: 30, estimate_drift_alert_pct: 15 },
            retention: Retention { spend_events_keep_days: 365 },
            tokenizer: TokenizerSection { cache_dir: PathBuf::from("~/.spendwall/tokenizers") },
            alerts: AlertsConfig::default(),
            anomaly: AnomalyDetectorCfg::default(),
            redaction: RedactionConfig::default(),
            auth: default_auth_cfg(),
            observability: ObservabilityCfg::default(),
        }
    }
}

fn default_auth_cfg() -> AuthCfg {
    AuthCfg {
        min_password_len: 12,
        session_ttl_secs: 86400,
        login_rate_limit: RateLimitCfg { attempts: 5, window_secs: 900 },
        oidc: OidcCfg::default(),
    }
}

impl Config {
    pub fn load_from_path(path: &std::path::Path) -> Result<Self, ConfigError> {
        let s = std::fs::read_to_string(path)?;
        let cfg: Self = toml::from_str(&s)?;
        cfg.validate()?;
        Ok(cfg)
    }
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.listeners.panel.port == 0 {
            return Err(ConfigError::Invalid("panel.port == 0".into()));
        }
        if self.listeners.proxy.port == 0 {
            return Err(ConfigError::Invalid("proxy.port == 0".into()));
        }
        // mcp_http.port is only validated when its listener is enabled — a
        // disabled listener never binds, so its port value is irrelevant.
        // Pinned by `config_rejects_mcp_http_zero_port_when_enabled`.
        if self.listeners.mcp_http.enabled && self.listeners.mcp_http.port == 0 {
            return Err(ConfigError::Invalid("mcp_http.port == 0 (with enabled = true)".into()));
        }
        // metrics.port is only validated when the exporter is enabled — a
        // disabled listener never binds, so its port value is irrelevant.
        // Mirrors the mcp_http rule above. Pinned by
        // `config_rejects_metrics_zero_port_when_enabled`.
        if self.listeners.metrics.enabled && self.listeners.metrics.port == 0 {
            return Err(ConfigError::Invalid("metrics.port == 0 (with enabled = true)".into()));
        }
        for cidr in &self.listeners.panel.trusted_proxies {
            if cidr.parse::<ipnet::IpNet>().is_err() {
                return Err(ConfigError::Invalid(format!(
                    "listeners.panel.trusted_proxies: invalid CIDR {cidr:?} (use e.g. \"172.28.0.0/16\")"
                )));
            }
        }
        match self.daemon.log_level.as_str() {
            "trace" | "debug" | "info" | "warn" | "error" => {}
            other => return Err(ConfigError::Invalid(format!("invalid log_level: {other}"))),
        }
        // OIDC fields are only validated when SSO is enabled — a disabled
        // section never starts a flow, so blank endpoints are irrelevant. When
        // enabled, the three load-bearing fields (issuer/client/redirect) must
        // be non-empty or the flow can never complete (fail-closed at startup).
        if self.auth.oidc.enabled {
            let o = &self.auth.oidc;
            if o.issuer_url.trim().is_empty() {
                return Err(ConfigError::Invalid("auth.oidc.issuer_url empty (with enabled = true)".into()));
            }
            if o.client_id.trim().is_empty() {
                return Err(ConfigError::Invalid("auth.oidc.client_id empty (with enabled = true)".into()));
            }
            if o.client_secret.trim().is_empty() {
                return Err(ConfigError::Invalid(
                    "auth.oidc.client_secret empty (with enabled = true)".into(),
                ));
            }
            if o.redirect_url.trim().is_empty() {
                return Err(ConfigError::Invalid(
                    "auth.oidc.redirect_url empty (with enabled = true)".into(),
                ));
            }
        }
        Ok(())
    }
    pub fn data_dir_expanded(&self) -> Result<std::path::PathBuf, ConfigError> {
        let s = shellexpand::tilde(&self.daemon.data_dir);
        Ok(std::path::PathBuf::from(s.into_owned()))
    }

    pub fn tokenizer_cache_dir_expanded(&self) -> Result<std::path::PathBuf, ConfigError> {
        let cow = self.tokenizer.cache_dir.to_string_lossy();
        let s = shellexpand::tilde(&cow);
        Ok(std::path::PathBuf::from(s.into_owned()))
    }

    /// Apply environment-variable overrides for container deployments.
    /// Reads the real process environment. Call this after loading config and
    /// before `validate()`.
    pub fn apply_env_overrides(&mut self) {
        self.apply_env_overrides_from(|k| std::env::var(k).ok());
    }

    /// Override core via an injected getter (testable without touching real env).
    pub fn apply_env_overrides_from(&mut self, get: impl Fn(&str) -> Option<String>) {
        if let Some(bind) = get("SPENDWALL_PANEL_BIND") {
            let bind = bind.trim();
            if !bind.is_empty() {
                self.listeners.panel.bind = bind.to_string();
            }
        }
        if let Some(bind) = get("SPENDWALL_PROXY_BIND") {
            let bind = bind.trim();
            if !bind.is_empty() {
                self.listeners.proxy.bind = bind.to_string();
            }
        }
        if let Some(tp) = get("SPENDWALL_TRUSTED_PROXIES") {
            self.listeners.panel.trusted_proxies =
                tp.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
        if let Some(v) = get("SPENDWALL_ANOMALY_ENABLED") {
            match v.trim() {
                "true" | "1" => self.anomaly.enabled = true,
                "false" | "0" => self.anomaly.enabled = false,
                _ => {}
            }
        }
        if let Some(v) = get("SPENDWALL_ANOMALY_EWMA_ALPHA") {
            if let Ok(f) = v.trim().parse::<f64>() {
                self.anomaly.ewma_alpha = f;
            }
        }
        if let Some(v) = get("SPENDWALL_ANOMALY_SENSITIVITY_K") {
            if let Ok(f) = v.trim().parse::<f64>() {
                self.anomaly.sensitivity_k = f;
            }
        }
        if let Some(v) = get("SPENDWALL_ANOMALY_MIN_OBSERVATIONS") {
            if let Ok(n) = v.trim().parse::<u64>() {
                self.anomaly.min_observations = n;
            }
        }
        if let Some(v) = get("SPENDWALL_ANOMALY_TICK_INTERVAL_SECS") {
            if let Ok(n) = v.trim().parse::<u64>() {
                self.anomaly.tick_interval_secs = n;
            }
        }
        if let Some(v) = get("SPENDWALL_ANOMALY_ALERT_COOLDOWN_SECS") {
            if let Ok(n) = v.trim().parse::<u64>() {
                self.anomaly.alert_cooldown_secs = n;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PricingTable {
    #[serde(rename = "model", default)]
    pub models: Vec<ModelPrice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelPrice {
    pub provider: String,
    pub name: String,
    pub input_cents_per_1m: i64,
    pub output_cents_per_1m: i64,
}

/// Canonical bundled pricing table — the single source of truth for default
/// per-model prices. Values are **cents per 1,000,000 tokens** (so a model
/// listed at $2.50/1M input is `250`). Using per-1M (not per-1K) is required
/// because modern model prices are fractions of a cent per 1K — integer
/// per-1K fields would round every such model to $0 and the firewall would
/// enforce nothing.
///
/// Conversion: `dollars_per_1M * 100 = cents_per_1M`.
///
/// SNAPSHOT as of ~2026-06 (public list pricing). Prices drift frequently;
/// operators should override via their own `pricing.toml`, which takes
/// precedence per-model but still falls back to this table for any model it
/// does not list (see `PricingTable::lookup`). Trailing-`*` globs cover a
/// whole model family that shares a price.
pub const DEFAULT_PRICING_TOML: &str = r#"# Spendwall bundled pricing — cents per 1,000,000 tokens.
# SNAPSHOT ~2026-12 from public list pricing; prices drift, treat as a floor.
# Conversion: dollars_per_1M * 100 = cents_per_1M (e.g. $2.50/1M -> 250).
# An operator pricing.toml overrides any model it lists but never loses
# coverage: lookups fall back to this table for models the operator omits.

# --- OpenAI ---------------------------------------------------------------
# GPT-6.3 Astra (released 2026-12-11) and GPT-6.2 Astra share one list price.
# OpenAI bills requests over 272K input tokens at a higher rate; this table
# uses the standard tier.
[[model]]
provider = "openai"
name = "gpt-6.3-astra"
input_cents_per_1m = 800
output_cents_per_1m = 4000

[[model]]
provider = "openai"
name = "gpt-6.2-astra"
input_cents_per_1m = 800
output_cents_per_1m = 4000

[[model]]
provider = "openai"
name = "gpt-4o"
input_cents_per_1m = 250
output_cents_per_1m = 1000

[[model]]
provider = "openai"
name = "gpt-4o-mini"
input_cents_per_1m = 15
output_cents_per_1m = 60

[[model]]
provider = "openai"
name = "gpt-4.1"
input_cents_per_1m = 200
output_cents_per_1m = 800

[[model]]
provider = "openai"
name = "gpt-4.1-mini"
input_cents_per_1m = 40
output_cents_per_1m = 160

[[model]]
provider = "openai"
name = "gpt-4.1-nano"
input_cents_per_1m = 10
output_cents_per_1m = 40

[[model]]
provider = "openai"
name = "o3"
input_cents_per_1m = 200
output_cents_per_1m = 800

[[model]]
provider = "openai"
name = "o3-mini"
input_cents_per_1m = 110
output_cents_per_1m = 440

[[model]]
provider = "openai"
name = "o4-mini"
input_cents_per_1m = 55
output_cents_per_1m = 220

# Family globs — match unknown point-revisions/snapshots of a family. Listed
# AFTER the exact rows above so exact matches win; the glob is the fallback.
[[model]]
provider = "openai"
name = "gpt-4o*"
input_cents_per_1m = 250
output_cents_per_1m = 1000

[[model]]
provider = "openai"
name = "gpt-4.1*"
input_cents_per_1m = 200
output_cents_per_1m = 800

# --- Anthropic ------------------------------------------------------------
# Claude 5 family: exact rows (no 5.x globs, so a future point release is
# never silently priced as an older one).
[[model]]
provider = "anthropic"
name = "claude-fable-5-2"
input_cents_per_1m = 800
output_cents_per_1m = 4000

[[model]]
provider = "anthropic"
name = "claude-mythos-5-2"
input_cents_per_1m = 800
output_cents_per_1m = 4000

[[model]]
provider = "anthropic"
name = "claude-fable-5-1"
input_cents_per_1m = 1000
output_cents_per_1m = 5000

[[model]]
provider = "anthropic"
name = "claude-fable-5"
input_cents_per_1m = 1000
output_cents_per_1m = 5000

[[model]]
provider = "anthropic"
name = "claude-opus-5-5"
input_cents_per_1m = 400
output_cents_per_1m = 2000

[[model]]
provider = "anthropic"
name = "claude-opus-5"
input_cents_per_1m = 500
output_cents_per_1m = 2500

[[model]]
provider = "anthropic"
name = "claude-sonnet-5-5"
input_cents_per_1m = 200
output_cents_per_1m = 1000

[[model]]
provider = "anthropic"
name = "claude-sonnet-5"
input_cents_per_1m = 200
output_cents_per_1m = 1000

# Haiku 5.5 is $0.10/$0.50 per 1M for prompts up to 100K tokens and
# $0.50/$2.50 beyond; this table uses the base tier.
[[model]]
provider = "anthropic"
name = "claude-haiku-5-5"
input_cents_per_1m = 10
output_cents_per_1m = 50

# Claude 4.x family globs (Opus 4.6-4.8, Sonnet 4.6, Haiku 4.5).
[[model]]
provider = "anthropic"
name = "claude-opus-4-*"
input_cents_per_1m = 500
output_cents_per_1m = 2500

[[model]]
provider = "anthropic"
name = "claude-sonnet-4-*"
input_cents_per_1m = 300
output_cents_per_1m = 1500

[[model]]
provider = "anthropic"
name = "claude-haiku-4-*"
input_cents_per_1m = 100
output_cents_per_1m = 500

# Legacy 3.5 Sonnet family.
[[model]]
provider = "anthropic"
name = "claude-3-5-sonnet-*"
input_cents_per_1m = 300
output_cents_per_1m = 1500
"#;

/// Parse `DEFAULT_PRICING_TOML` exactly once, then hand out shared refs. The
/// const is a compile-time literal we author, so the parse is infallible in
/// practice; `expect` here would only fire on a malformed edit to the literal
/// above (caught by `pricing_tests`).
fn default_pricing_table() -> &'static PricingTable {
    static TABLE: std::sync::OnceLock<PricingTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        toml::from_str(DEFAULT_PRICING_TOML).expect("DEFAULT_PRICING_TOML must be valid TOML")
    })
}

impl Default for PricingTable {
    /// The default table is the bundled snapshot, so an operator who never
    /// ships a `pricing.toml` still gets non-zero prices for known models
    /// (the firewall enforces *something* out of the box).
    fn default() -> Self {
        default_pricing_table().clone()
    }
}

impl PricingTable {
    pub fn load_from_path(path: &std::path::Path) -> Result<Self, ConfigError> {
        let s = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&s)?)
    }

    /// Resolve a (provider, model) price. Tries this table first (exact, then
    /// trailing-`*` glob); on a miss it falls back to the bundled default
    /// table the same way. So an operator `pricing.toml` overrides per-model
    /// but never loses coverage for models it does not list. A genuinely
    /// unknown model (in neither table) still returns `None` → 0 cents.
    pub fn lookup(&self, provider: &str, model: &str) -> Option<&ModelPrice> {
        if let Some(p) = Self::lookup_in(&self.models, provider, model) {
            return Some(p);
        }
        // Fall back to the bundled defaults. Skip the borrow when `self` *is*
        // the default table (e.g. `PricingTable::default()`), since we already
        // searched the same Vec contents above.
        let defaults = default_pricing_table();
        if std::ptr::eq(self, defaults) {
            return None;
        }
        Self::lookup_in(&defaults.models, provider, model)
    }

    /// Exact match first, then a trailing-`*` glob (prefix) match, within a
    /// single model list.
    fn lookup_in<'a>(models: &'a [ModelPrice], provider: &str, model: &str) -> Option<&'a ModelPrice> {
        if let Some(p) = models.iter().find(|m| m.provider == provider && m.name == model) {
            return Some(p);
        }
        models.iter().find(|m| {
            m.provider == provider && m.name.strip_suffix('*').is_some_and(|prefix| model.starts_with(prefix))
        })
    }
}

impl ModelPrice {
    /// Cents = ceil(input_tokens * input_price / 1_000_000) + ceil(output_tokens * output_price / 1_000_000),
    /// where prices are cents-per-1,000,000-tokens. Ceil avoids under-counting
    /// partial-1M usage that would otherwise round to zero.
    pub fn estimate_cents(&self, input_tokens: i64, output_tokens: i64) -> i64 {
        fn ceil_div_1m(tokens: i64, cents_per_1m: i64) -> i64 {
            if tokens <= 0 || cents_per_1m <= 0 {
                return 0;
            }
            // Cast through u64 because `i64::div_ceil` is unstable in Rust 1.92;
            // both operands are guarded non-negative above so the cast is lossless.
            let t = tokens as u64;
            let p = cents_per_1m as u64;
            let n = t.saturating_mul(p);
            n.div_ceil(1_000_000) as i64
        }
        ceil_div_1m(input_tokens, self.input_cents_per_1m)
            + ceil_div_1m(output_tokens, self.output_cents_per_1m)
    }
}

#[cfg(test)]
mod docker_trust_tests {
    use super::*;

    #[test]
    fn trusted_proxies_defaults_empty_and_parses() {
        let c = Config::default();
        assert!(c.listeners.panel.trusted_proxies.is_empty());
        assert!(c.listeners.panel.trusted_nets().is_empty());
    }

    #[test]
    fn trusted_nets_parses_cidrs() {
        let mut c = Config::default();
        c.listeners.panel.trusted_proxies = vec!["172.28.0.0/16".into(), "127.0.0.1/32".into()];
        let nets = c.listeners.panel.trusted_nets();
        assert_eq!(nets.len(), 2);
        assert!(nets.iter().any(|n| n.contains(&"172.28.5.9".parse::<std::net::IpAddr>().unwrap())));
    }

    #[test]
    fn validate_rejects_bad_cidr() {
        let mut c = Config::default();
        c.listeners.panel.trusted_proxies = vec!["not-a-cidr".into()];
        assert!(c.validate().is_err());
    }

    #[test]
    fn env_overrides_bind_and_trusted_proxies() {
        let mut c = Config::default();
        // Apply the override logic directly against an injected map to avoid
        // mutating real process env in a parallel test suite.
        c.apply_env_overrides_from(|k| match k {
            "SPENDWALL_PANEL_BIND" => Some("0.0.0.0".into()),
            "SPENDWALL_TRUSTED_PROXIES" => Some("172.28.0.0/16, 10.0.0.0/8".into()),
            _ => None,
        });
        assert_eq!(c.listeners.panel.bind, "0.0.0.0");
        assert_eq!(c.listeners.panel.trusted_proxies, vec!["172.28.0.0/16", "10.0.0.0/8"]);
    }

    #[test]
    fn env_override_sets_proxy_bind() {
        let mut c = Config::default();
        assert_eq!(c.listeners.proxy.bind, "127.0.0.1"); // default
        c.apply_env_overrides_from(|k| match k {
            "SPENDWALL_PROXY_BIND" => Some("0.0.0.0".into()),
            _ => None,
        });
        assert_eq!(c.listeners.proxy.bind, "0.0.0.0");
    }

    #[test]
    fn env_override_proxy_bind_ignores_blank() {
        let mut c = Config::default();
        c.apply_env_overrides_from(|k| match k {
            "SPENDWALL_PROXY_BIND" => Some("   ".into()),
            _ => None,
        });
        assert_eq!(c.listeners.proxy.bind, "127.0.0.1"); // unchanged
    }
}

#[cfg(test)]
mod anomaly_cfg_tests {
    use super::*;

    #[test]
    fn anomaly_defaults_are_conservative() {
        let c = Config::default();
        assert!(c.anomaly.enabled);
        assert_eq!(c.anomaly.sensitivity_k, 3.0);
        assert_eq!(c.anomaly.min_observations, 20);
        assert_eq!(c.anomaly.tick_interval_secs, 300);
        assert_eq!(c.anomaly.alert_cooldown_secs, 3600);
    }

    #[test]
    fn env_overrides_anomaly_fields() {
        let mut c = Config::default();
        c.apply_env_overrides_from(|k| match k {
            "SPENDWALL_ANOMALY_ENABLED" => Some("false".into()),
            "SPENDWALL_ANOMALY_SENSITIVITY_K" => Some("4.5".into()),
            "SPENDWALL_ANOMALY_MIN_OBSERVATIONS" => Some("50".into()),
            _ => None,
        });
        assert!(!c.anomaly.enabled);
        assert_eq!(c.anomaly.sensitivity_k, 4.5);
        assert_eq!(c.anomaly.min_observations, 50);
    }

    #[test]
    fn env_override_anomaly_ignores_garbage() {
        let mut c = Config::default();
        c.apply_env_overrides_from(|k| match k {
            "SPENDWALL_ANOMALY_SENSITIVITY_K" => Some("not-a-number".into()),
            _ => None,
        });
        assert_eq!(c.anomaly.sensitivity_k, 3.0); // unchanged
    }
}
