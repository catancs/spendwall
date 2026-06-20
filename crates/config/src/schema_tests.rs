#![allow(non_snake_case)]
use super::schema::*;

#[test]
fn config_default_tokenizer_cache_dir_is_under_data_dir() {
    let cfg = Config::default();
    // cache_dir is stored in tilde-form (matching daemon.data_dir convention);
    // expansion happens at the use site via Config::data_dir_expanded() and the
    // analogous tokenizer_cache_dir_expanded() helper landed alongside Phase 2.
    assert!(cfg.tokenizer.cache_dir.starts_with("~"));
    assert!(cfg.tokenizer.cache_dir.ends_with("tokenizers"));
}

#[test]
fn config_reconciliation_defaults_30s_15pct() {
    let cfg = Config::default();
    assert_eq!(cfg.reconciliation.interval_secs, 30);
    assert_eq!(cfg.reconciliation.estimate_drift_alert_pct, 15);
}

#[test]
fn config_provider_usage_bases_default_to_apis() {
    let cfg = Config::default();
    assert_eq!(cfg.providers.anthropic.usage_base.as_deref(), Some("https://api.anthropic.com"));
    assert_eq!(cfg.providers.openai.usage_base.as_deref(), Some("https://api.openai.com"));
}

#[test]
fn config_default_panel_port_is_4747() {
    let c = Config::default();
    assert_eq!(c.listeners.panel.port, 4747);
    assert_eq!(c.listeners.panel.bind, "127.0.0.1");
    assert_eq!(c.listeners.panel.auth_mode, AuthMode::Auto);
}

#[test]
fn config_parses_minimal_toml() {
    let toml_str = r#"
[daemon]
data_dir = "~/.spendwall"
log_level = "info"

[listeners.panel]
port = 4747
bind = "127.0.0.1"
auth_mode = "auto"
csrf_ttl_secs = 3600

[listeners.proxy]
port = 4748
bind = "127.0.0.1"

[listeners.sdk_uds]
path = "~/.spendwall/spendwall.sock"
mode = "0600"

[listeners.mcp_stdio]
enabled = true

[listeners.mcp_http]
enabled = false
port = 4749
bind = "127.0.0.1"

[providers.openai]
upstream_base = "https://api.openai.com"
estimated_output_tokens_default = 512

[providers.anthropic]
upstream_base = "https://api.anthropic.com"
estimated_output_tokens_default = 1024

[providers.stripe]
api_base = "https://api.stripe.com"
webhook_path = "/webhooks/stripe"

[fail_open]
proxy_on_policy_unavailable = true
proxy_on_audit_unavailable = true
sdk_on_daemon_unavailable = true
mcp_on_policy_unavailable = false
stripe_webhook_on_policy_unavailable = false

[reconciliation]
interval_secs = 30
estimate_drift_alert_pct = 15

[retention]
spend_events_keep_days = 365
"#;
    let c: Config = toml::from_str(toml_str).unwrap();
    assert!(c.fail_open.proxy_on_policy_unavailable);
    assert_eq!(c.providers.anthropic.estimated_output_tokens_default, 1024);
    assert_eq!(c.retention.spend_events_keep_days, 365);
}

#[test]
fn config_rejects_bad_port() {
    // toml parse succeeds (it's just an int) but validate() rejects 0.
    let mut c = Config::default();
    c.listeners.panel.port = 0;
    assert!(c.validate().is_err());
}

#[test]
fn config_rejects_invalid_log_level() {
    let mut c = Config::default();
    c.daemon.log_level = "BARK".into();
    assert!(c.validate().is_err());
}

#[test]
fn config_tokenizer_cache_dir_expanded__expands_tilde() {
    let cfg = Config::default();
    let expanded = cfg.tokenizer_cache_dir_expanded().unwrap();
    assert!(!expanded.to_string_lossy().contains('~'));
    assert!(expanded.ends_with("tokenizers"));
}

#[test]
fn config_rejects_mcp_http_zero_port_when_enabled() {
    // mcp_http port validation is gated on `enabled`: a disabled listener
    // with port 0 is fine (never binds), but an enabled listener with port 0
    // would silently bind a random port at runtime.
    let mut c = Config::default();
    c.listeners.mcp_http.enabled = true;
    c.listeners.mcp_http.port = 0;
    assert!(c.validate().is_err());

    // Sanity: same zero port with enabled = false is allowed.
    c.listeners.mcp_http.enabled = false;
    assert!(c.validate().is_ok());
}

#[test]
fn config_metrics_listener_defaults_off_loopback_9090() {
    let c = Config::default();
    assert!(!c.listeners.metrics.enabled);
    assert_eq!(c.listeners.metrics.bind, "127.0.0.1");
    assert_eq!(c.listeners.metrics.port, 9090);
}

#[test]
fn config_omitting_metrics_block_defaults_to_off() {
    // A config.toml without a [listeners.metrics] block must still parse (the
    // field is serde-defaulted) and end up with the exporter disabled. This is
    // the backward-compat guarantee for existing on-disk configs.
    let toml_str = r#"
[daemon]
data_dir = "~/.spendwall"
log_level = "info"

[listeners.panel]
port = 4747
bind = "127.0.0.1"
auth_mode = "auto"
csrf_ttl_secs = 3600

[listeners.proxy]
port = 4748
bind = "127.0.0.1"

[listeners.sdk_uds]
path = "~/.spendwall/spendwall.sock"
mode = "0600"

[listeners.mcp_stdio]
enabled = true

[listeners.mcp_http]
enabled = false
port = 4749
bind = "127.0.0.1"

[providers.openai]
upstream_base = "https://api.openai.com"
estimated_output_tokens_default = 512

[providers.anthropic]
upstream_base = "https://api.anthropic.com"
estimated_output_tokens_default = 1024

[providers.stripe]
api_base = "https://api.stripe.com"
webhook_path = "/webhooks/stripe"

[fail_open]
proxy_on_policy_unavailable = true
proxy_on_audit_unavailable = true
sdk_on_daemon_unavailable = true
mcp_on_policy_unavailable = false
stripe_webhook_on_policy_unavailable = false

[reconciliation]
interval_secs = 30
estimate_drift_alert_pct = 15

[retention]
spend_events_keep_days = 365
"#;
    let c: Config = toml::from_str(toml_str).unwrap();
    assert!(!c.listeners.metrics.enabled);
    assert_eq!(c.listeners.metrics.port, 9090);
}

#[test]
fn config_metrics_listener_round_trips_through_toml() {
    // Explicit [listeners.metrics] block parses, and a Config serializes back
    // to a form that re-parses identically (round-trip).
    let mut c = Config::default();
    c.listeners.metrics = MetricsCfg { enabled: true, bind: "0.0.0.0".into(), port: 9464 };

    let serialized = toml::to_string(&c).unwrap();
    let reparsed: Config = toml::from_str(&serialized).unwrap();
    assert_eq!(reparsed.listeners.metrics, c.listeners.metrics);
    assert!(reparsed.listeners.metrics.enabled);
    assert_eq!(reparsed.listeners.metrics.bind, "0.0.0.0");
    assert_eq!(reparsed.listeners.metrics.port, 9464);
}

#[test]
fn config_rejects_metrics_zero_port_when_enabled() {
    // metrics port validation is gated on `enabled`, mirroring mcp_http: a
    // disabled listener with port 0 is fine (never binds), but an enabled
    // listener with port 0 would silently bind a random port at runtime.
    let mut c = Config::default();
    c.listeners.metrics.enabled = true;
    c.listeners.metrics.port = 0;
    assert!(c.validate().is_err());

    // Sanity: same zero port with enabled = false is allowed.
    c.listeners.metrics.enabled = false;
    assert!(c.validate().is_ok());
}

#[test]
fn config_observability_otel_defaults_disabled() {
    let c = Config::default();
    assert_eq!(c.observability.otel_endpoint, None);
}

#[test]
fn config_omitting_observability_block_defaults_to_disabled() {
    // A config.toml without an [observability] block must still parse (the
    // section is serde-defaulted) and end up with OTel export disabled — the
    // backward-compat guarantee for existing on-disk configs. We reuse the
    // minimal TOML from `config_parses_minimal_toml` (no [observability]).
    let toml_str = r#"
[daemon]
data_dir = "~/.spendwall"
log_level = "info"

[listeners.panel]
port = 4747
bind = "127.0.0.1"
auth_mode = "auto"
csrf_ttl_secs = 3600

[listeners.proxy]
port = 4748
bind = "127.0.0.1"

[listeners.sdk_uds]
path = "~/.spendwall/spendwall.sock"
mode = "0600"

[listeners.mcp_stdio]
enabled = true

[listeners.mcp_http]
enabled = false
port = 4749
bind = "127.0.0.1"

[providers.openai]
upstream_base = "https://api.openai.com"
estimated_output_tokens_default = 512

[providers.anthropic]
upstream_base = "https://api.anthropic.com"
estimated_output_tokens_default = 1024

[providers.stripe]
api_base = "https://api.stripe.com"
webhook_path = "/webhooks/stripe"

[fail_open]
proxy_on_policy_unavailable = true
proxy_on_audit_unavailable = true
sdk_on_daemon_unavailable = true
mcp_on_policy_unavailable = false
stripe_webhook_on_policy_unavailable = false

[reconciliation]
interval_secs = 30
estimate_drift_alert_pct = 15

[retention]
spend_events_keep_days = 365
"#;
    let c: Config = toml::from_str(toml_str).unwrap();
    assert_eq!(c.observability.otel_endpoint, None);
}

#[test]
fn config_observability_otel_endpoint_round_trips_through_toml() {
    // An explicit [observability] block with otel_endpoint parses, and a
    // Config serializes back to a form that re-parses identically (round-trip).
    let mut c = Config::default();
    c.observability.otel_endpoint = Some("http://localhost:4318/v1/metrics".into());

    let serialized = toml::to_string(&c).unwrap();
    let reparsed: Config = toml::from_str(&serialized).unwrap();
    assert_eq!(reparsed.observability, c.observability);
    assert_eq!(reparsed.observability.otel_endpoint.as_deref(), Some("http://localhost:4318/v1/metrics"));
}

#[test]
fn config_observability_none_endpoint_is_omitted_from_toml() {
    // `skip_serializing_if = "Option::is_none"`: a disabled endpoint must not
    // emit an `otel_endpoint = ...` key (keeps serialized config clean and
    // mirrors the other optional fields' behavior).
    let c = Config::default();
    let serialized = toml::to_string(&c).unwrap();
    assert!(!serialized.contains("otel_endpoint"), "None endpoint must not serialize a key:\n{serialized}");
}

#[test]
fn auth_cfg_defaults() {
    let c = Config::default();
    assert_eq!(c.auth.min_password_len, 12);
    assert_eq!(c.auth.login_rate_limit.attempts, 5);
    assert_eq!(c.auth.login_rate_limit.window_secs, 900);
    assert_eq!(c.auth.session_ttl_secs, 86400);
}

#[test]
fn oidc_defaults_disabled_with_standard_scopes() {
    let c = Config::default();
    assert!(!c.auth.oidc.enabled);
    assert_eq!(c.auth.oidc.scopes, "openid email profile groups");
    assert_eq!(c.auth.oidc.group_claim, "groups");
    assert!(c.auth.oidc.group_role_map.is_empty());
    assert!(c.auth.oidc.group_team_map.is_empty());
}

#[test]
fn config_without_oidc_block_still_loads_disabled() {
    // An existing config.toml whose [auth] block predates SSO must keep loading
    // and end up with OIDC disabled (serde default), preserving upgrade safety.
    let toml_str = r#"
[daemon]
data_dir = "~/.spendwall"
log_level = "info"

[listeners.panel]
port = 4747
bind = "127.0.0.1"
auth_mode = "auto"
csrf_ttl_secs = 3600

[listeners.proxy]
port = 4748
bind = "127.0.0.1"

[listeners.sdk_uds]
path = "~/.spendwall/spendwall.sock"
mode = "0600"

[listeners.mcp_stdio]
enabled = true

[listeners.mcp_http]
enabled = false
port = 4749
bind = "127.0.0.1"

[providers.openai]
upstream_base = "https://api.openai.com"
estimated_output_tokens_default = 512

[providers.anthropic]
upstream_base = "https://api.anthropic.com"
estimated_output_tokens_default = 1024

[providers.stripe]
api_base = "https://api.stripe.com"
webhook_path = "/webhooks/stripe"

[fail_open]
proxy_on_policy_unavailable = true
proxy_on_audit_unavailable = true
sdk_on_daemon_unavailable = true
mcp_on_policy_unavailable = false
stripe_webhook_on_policy_unavailable = false

[reconciliation]
interval_secs = 30
estimate_drift_alert_pct = 15

[retention]
spend_events_keep_days = 365

[auth]
min_password_len = 12
session_ttl_secs = 86400

[auth.login_rate_limit]
attempts = 5
window_secs = 900
"#;
    let c: Config = toml::from_str(toml_str).unwrap();
    assert!(!c.auth.oidc.enabled);
    assert!(c.validate().is_ok());
}

#[test]
fn oidc_validate_rejects_missing_fields_when_enabled() {
    let mut c = Config::default();
    c.auth.oidc.enabled = true;
    // All endpoints blank → rejected.
    assert!(c.validate().is_err());
    c.auth.oidc.issuer_url = "https://accounts.example.com".into();
    assert!(c.validate().is_err()); // client_id still blank
    c.auth.oidc.client_id = "client-123".into();
    assert!(c.validate().is_err()); // client_secret still blank
    c.auth.oidc.client_secret = "shh".into();
    assert!(c.validate().is_err()); // redirect_url still blank
    c.auth.oidc.redirect_url = "https://panel.example.com/api/auth/oidc/callback".into();
    assert!(c.validate().is_ok()); // all four present
}

#[test]
fn oidc_disabled_with_blank_fields_is_valid() {
    // Sanity: the blank-field validation is gated on `enabled` — a disabled
    // section never starts a flow so blanks are fine.
    let mut c = Config::default();
    c.auth.oidc.enabled = false;
    assert!(c.auth.oidc.issuer_url.is_empty());
    assert!(c.validate().is_ok());
}

#[test]
fn oidc_round_trips_through_toml() {
    let mut c = Config::default();
    c.auth.oidc.enabled = true;
    c.auth.oidc.issuer_url = "https://accounts.example.com".into();
    c.auth.oidc.client_id = "client-123".into();
    c.auth.oidc.client_secret = "shh".into();
    c.auth.oidc.redirect_url = "https://panel.example.com/api/auth/oidc/callback".into();
    c.auth.oidc.group_role_map.insert("spendwall-admins".into(), "admin".into());
    c.auth.oidc.group_team_map.insert("team-research".into(), "research".into());

    let serialized = toml::to_string(&c).unwrap();
    let reparsed: Config = toml::from_str(&serialized).unwrap();
    assert_eq!(reparsed.auth.oidc, c.auth.oidc);
    assert_eq!(reparsed.auth.oidc.group_role_map.get("spendwall-admins").map(String::as_str), Some("admin"));
}
