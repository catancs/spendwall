//! `gateway.toml` config types, load, and validation.
//!
//! Mirrors the established side-file idiom (`caps.toml`, `pricing.toml`): a
//! missing file is *not* an error (the gateway is inert by default), but a file
//! that exists and fails to parse or validate is a loud error so an operator
//! never thinks a broken routing config is in effect.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use thiserror::Error;

/// Top-level on-disk shape of `gateway.toml`.
///
/// `pool` and `rule` are array-of-tables (`[[pool]]`, `[[rule]]`); `cache` is a
/// single optional table that defaults when absent.
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
pub struct GatewayConfig {
    #[serde(default, rename = "pool")]
    pub pools: Vec<Pool>,
    #[serde(default, rename = "rule")]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub cache: CacheCfg,
}

/// A pool groups redundant upstreams of ONE wire format.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Pool {
    pub name: String,
    /// "anthropic" | "openai" — must match the endpoint's wire format.
    pub wire: String,
    /// Opt-in response cache for this pool (off by default).
    #[serde(default)]
    pub cache: bool,
    #[serde(default, rename = "member")]
    pub members: Vec<Member>,
    #[serde(default)]
    pub health: HealthCfg,
}

/// One upstream within a pool: a base URL, a load-balancing weight, and optional
/// per-member header overrides (e.g. an alternate account key).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Member {
    pub base_url: String,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

fn default_weight() -> u32 {
    1
}

/// Per-pool health config: passive circuit-breaker thresholds + optional active
/// probing.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct HealthCfg {
    /// Background liveness probing for this pool's members.
    #[serde(default)]
    pub active: bool,
    /// Cheap GET path used by the active probe.
    #[serde(default = "default_probe_path")]
    pub probe_path: String,
    /// Seconds between probe sweeps.
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
    /// Consecutive failures that trip the circuit Open.
    #[serde(default = "default_fail_threshold")]
    pub fail_threshold: u32,
    /// Seconds the circuit stays Open before allowing a HalfOpen trial.
    #[serde(default = "default_open_secs")]
    pub open_secs: u64,
}

fn default_probe_path() -> String {
    "/v1/models".to_string()
}
fn default_interval_secs() -> u64 {
    30
}
fn default_fail_threshold() -> u32 {
    3
}
fn default_open_secs() -> u64 {
    60
}

impl Default for HealthCfg {
    fn default() -> Self {
        Self {
            active: false,
            probe_path: default_probe_path(),
            interval_secs: default_interval_secs(),
            fail_threshold: default_fail_threshold(),
            open_secs: default_open_secs(),
        }
    }
}

/// A routing rule: a matcher + the pool to route to. Rules are first-match-wins
/// in file order.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Rule {
    #[serde(rename = "match")]
    pub matcher: Match,
    pub pool: String,
}

/// Match predicates for a rule. `None`/empty fields are wildcards. `tag` is
/// all-of (every listed key/value must be present and equal).
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
pub struct Match {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub tag: HashMap<String, String>,
}

/// Global response-cache settings — only consulted by pools with `cache = true`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct CacheCfg {
    #[serde(default = "default_max_entries")]
    pub max_entries: u64,
    #[serde(default = "default_ttl_secs")]
    pub ttl_secs: u64,
}

fn default_max_entries() -> u64 {
    1000
}
fn default_ttl_secs() -> u64 {
    300
}

impl Default for CacheCfg {
    fn default() -> Self {
        Self {
            max_entries: default_max_entries(),
            ttl_secs: default_ttl_secs(),
        }
    }
}

/// Config load / validation errors. Mirrors `CapsFileError` (Io + Toml) plus a
/// generic `Validation` variant for the gateway's structural invariants.
#[derive(Debug, Error)]
pub enum GatewayConfigError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("validation: {0}")]
    Validation(String),
}

const VALID_WIRES: &[&str] = &["anthropic", "openai"];

impl GatewayConfig {
    /// Read and parse `gateway.toml`. A missing file is treated as an empty
    /// (inert) document — the gateway is purely additive and starts off. A file
    /// that exists but fails to parse or validate is an error.
    pub fn load_from_path(path: &Path) -> Result<Self, GatewayConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let s = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&s)?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Structural invariants:
    /// - pool names are unique;
    /// - every `rule.pool` names an existing pool;
    /// - every pool `wire` is one of {anthropic, openai};
    /// - every pool has at least one member;
    /// - every member weight is >= 1.
    pub fn validate(&self) -> Result<(), GatewayConfigError> {
        let mut seen = std::collections::HashSet::new();
        for pool in &self.pools {
            if !seen.insert(pool.name.as_str()) {
                return Err(GatewayConfigError::Validation(format!(
                    "duplicate pool name: {}",
                    pool.name
                )));
            }
            if !VALID_WIRES.contains(&pool.wire.as_str()) {
                return Err(GatewayConfigError::Validation(format!(
                    "pool '{}' has invalid wire '{}' (expected anthropic|openai)",
                    pool.name, pool.wire
                )));
            }
            if pool.members.is_empty() {
                return Err(GatewayConfigError::Validation(format!(
                    "pool '{}' has no members",
                    pool.name
                )));
            }
            for (i, m) in pool.members.iter().enumerate() {
                if m.weight < 1 {
                    return Err(GatewayConfigError::Validation(format!(
                        "pool '{}' member {} has weight {} (must be >= 1)",
                        pool.name, i, m.weight
                    )));
                }
            }
        }
        for rule in &self.rules {
            if !self.pools.iter().any(|p| p.name == rule.pool) {
                return Err(GatewayConfigError::Validation(format!(
                    "rule references unknown pool: {}",
                    rule.pool
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(url: &str, weight: u32) -> Member {
        Member {
            base_url: url.to_string(),
            weight,
            headers: HashMap::new(),
        }
    }

    fn pool(name: &str, wire: &str) -> Pool {
        Pool {
            name: name.to_string(),
            wire: wire.to_string(),
            cache: false,
            members: vec![member("https://a", 1)],
            health: HealthCfg::default(),
        }
    }

    #[test]
    fn missing_file_is_inert_default() {
        let path = std::path::Path::new("/nonexistent/gateway.toml");
        let cfg = GatewayConfig::load_from_path(path).unwrap();
        assert_eq!(cfg, GatewayConfig::default());
        assert!(cfg.pools.is_empty());
        assert!(cfg.rules.is_empty());
    }

    #[test]
    fn parses_full_document_with_defaults() {
        let toml_src = r#"
            [[pool]]
            name = "anthropic-prod"
            wire = "anthropic"
            cache = true
              [[pool.member]]
              base_url = "https://api.anthropic.com"
              weight = 3
              headers = { "x-api-key" = "sk-ant-x" }
              [[pool.member]]
              base_url = "https://backup.internal"
              [pool.health]
              active = true
              interval_secs = 10

            [[rule]]
            match = { model = "claude-*", tag = { env = "prod" } }
            pool = "anthropic-prod"

            [cache]
            max_entries = 50
            ttl_secs = 60
        "#;
        let cfg: GatewayConfig = toml::from_str(toml_src).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.pools.len(), 1);
        let p = &cfg.pools[0];
        assert_eq!(p.wire, "anthropic");
        assert!(p.cache);
        assert_eq!(p.members.len(), 2);
        assert_eq!(p.members[0].weight, 3);
        // Member 2 omitted weight -> default 1.
        assert_eq!(p.members[1].weight, 1);
        assert_eq!(p.members[0].headers.get("x-api-key").unwrap(), "sk-ant-x");
        assert!(p.health.active);
        assert_eq!(p.health.interval_secs, 10);
        // probe_path omitted -> default.
        assert_eq!(p.health.probe_path, "/v1/models");
        assert_eq!(p.health.fail_threshold, 3);
        assert_eq!(cfg.rules.len(), 1);
        assert_eq!(cfg.rules[0].pool, "anthropic-prod");
        assert_eq!(cfg.rules[0].matcher.model.as_deref(), Some("claude-*"));
        assert_eq!(cfg.cache.max_entries, 50);
        assert_eq!(cfg.cache.ttl_secs, 60);
    }

    #[test]
    fn cache_block_absent_uses_defaults() {
        let cfg: GatewayConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.cache.max_entries, 1000);
        assert_eq!(cfg.cache.ttl_secs, 300);
    }

    #[test]
    fn rejects_duplicate_pool_names() {
        let cfg = GatewayConfig {
            pools: vec![pool("dup", "anthropic"), pool("dup", "openai")],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        let err = cfg.validate().unwrap_err();
        assert!(matches!(err, GatewayConfigError::Validation(_)));
        assert!(err.to_string().contains("duplicate pool name"));
    }

    #[test]
    fn rejects_dangling_rule_pool() {
        let cfg = GatewayConfig {
            pools: vec![pool("real", "anthropic")],
            rules: vec![Rule {
                matcher: Match::default(),
                pool: "ghost".to_string(),
            }],
            cache: CacheCfg::default(),
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("unknown pool"));
    }

    #[test]
    fn rejects_bad_wire() {
        let cfg = GatewayConfig {
            pools: vec![pool("p", "gemini")],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("invalid wire"));
    }

    #[test]
    fn rejects_pool_with_no_members() {
        let mut p = pool("p", "anthropic");
        p.members.clear();
        let cfg = GatewayConfig {
            pools: vec![p],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("no members"));
    }

    #[test]
    fn rejects_zero_weight_member() {
        let mut p = pool("p", "anthropic");
        p.members[0].weight = 0;
        let cfg = GatewayConfig {
            pools: vec![p],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("must be >= 1"));
    }

    #[test]
    fn load_from_path_rejects_invalid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gateway.toml");
        // Valid TOML, invalid config (dangling rule).
        std::fs::write(
            &path,
            r#"
            [[rule]]
            match = { model = "*" }
            pool = "nope"
        "#,
        )
        .unwrap();
        let err = GatewayConfig::load_from_path(&path).unwrap_err();
        assert!(matches!(err, GatewayConfigError::Validation(_)));
    }
}
