use serde::{Deserialize, Serialize};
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StripeCfg {
    pub api_base: String,
    pub webhook_path: String,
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
                sdk_uds: SdkUdsCfg { path: "~/.spendwall/spendwall.sock".into(), mode: "0600".into() },
                mcp_stdio: McpStdioCfg { enabled: true },
                mcp_http: McpHttpCfg { enabled: false, bind: "127.0.0.1".into(), port: 4749 },
            },
            providers: Providers {
                openai: ProviderCfg {
                    upstream_base: "https://api.openai.com".into(),
                    estimated_output_tokens_default: 512,
                },
                anthropic: ProviderCfg {
                    upstream_base: "https://api.anthropic.com".into(),
                    estimated_output_tokens_default: 1024,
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
        }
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
}
