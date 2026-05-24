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
    /// Privacy redaction for tag values that get persisted to the audit
    /// DB. Default = no redaction (all tag values stored as-is). See
    /// `spendwall_core::RedactionConfig` for semantics.
    #[serde(default)]
    pub redaction: RedactionConfig,
    #[serde(default = "default_auth_cfg")]
    pub auth: AuthCfg,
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthCfg {
    pub min_password_len: usize,
    pub session_ttl_secs: i64,
    pub login_rate_limit: RateLimitCfg,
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
                },
                proxy: ProxyCfg { bind: "127.0.0.1".into(), port: 4748 },
                sdk_uds: SdkUdsCfg { path: "spendwall.sock".into(), mode: "0600".into() },
                mcp_stdio: McpStdioCfg { enabled: true },
                mcp_http: McpHttpCfg { enabled: false, bind: "127.0.0.1".into(), port: 4749 },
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
            redaction: RedactionConfig::default(),
            auth: default_auth_cfg(),
        }
    }
}

fn default_auth_cfg() -> AuthCfg {
    AuthCfg {
        min_password_len: 12,
        session_ttl_secs: 86400,
        login_rate_limit: RateLimitCfg { attempts: 5, window_secs: 900 },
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
        match self.daemon.log_level.as_str() {
            "trace" | "debug" | "info" | "warn" | "error" => {}
            other => return Err(ConfigError::Invalid(format!("invalid log_level: {other}"))),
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PricingTable {
    #[serde(rename = "model", default)]
    pub models: Vec<ModelPrice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelPrice {
    pub provider: String,
    pub name: String,
    pub input_cents_per_1k: i64,
    pub output_cents_per_1k: i64,
}

impl PricingTable {
    pub fn load_from_path(path: &std::path::Path) -> Result<Self, ConfigError> {
        let s = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&s)?)
    }

    pub fn lookup(&self, provider: &str, model: &str) -> Option<&ModelPrice> {
        // Exact match first.
        if let Some(p) = self.models.iter().find(|m| m.provider == provider && m.name == model) {
            return Some(p);
        }
        // Glob fallback — pattern with trailing '*' matches by prefix.
        self.models.iter().find(|m| {
            m.provider == provider && m.name.strip_suffix('*').is_some_and(|prefix| model.starts_with(prefix))
        })
    }
}

impl ModelPrice {
    /// Cents = ceil(input_tokens * input_price / 1000) + ceil(output_tokens * output_price / 1000).
    /// Ceil avoids under-counting partial-1k usage that would otherwise round to zero.
    pub fn estimate_cents(&self, input_tokens: i64, output_tokens: i64) -> i64 {
        fn ceil_div_1k(tokens: i64, cents_per_1k: i64) -> i64 {
            if tokens <= 0 || cents_per_1k <= 0 {
                return 0;
            }
            // Cast through u64 because `i64::div_ceil` is unstable in Rust 1.92;
            // both operands are guarded non-negative above so the cast is lossless.
            let t = tokens as u64;
            let p = cents_per_1k as u64;
            let n = t.saturating_mul(p);
            n.div_ceil(1000) as i64
        }
        ceil_div_1k(input_tokens, self.input_cents_per_1k)
            + ceil_div_1k(output_tokens, self.output_cents_per_1k)
    }
}
