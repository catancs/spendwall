//! Same-format multi-provider gateway for the Spendwall proxy.
//!
//! Declarative, rule-based routing of requests to *pools* of redundant
//! upstreams of one wire format, with smooth weighted round-robin load
//! balancing, ordered failover, passive circuit breaking + optional active
//! health probes, and an opt-in in-memory response cache.
//!
//! **Hard scope boundary — same wire format only.** The gateway never
//! translates between provider wire formats; it only chooses *where within that
//! wire format* a request goes (base URL + header swap). It is **inert by
//! default**: with no `gateway.toml` (or no matching rule) it returns
//! [`Route::Default`] and the proxy uses its existing single-upstream path.
//!
//! This crate is pure routing/health/cache logic — no axum, no DB, no audit
//! dependency. The proxy integrates via [`GatewayState`] (a later wave).

pub mod cache;
pub mod config;
pub mod health;
pub mod router;
pub mod watcher;

pub use cache::CachedResponse;
pub use watcher::GatewayWatcher;
pub use config::{
    CacheCfg, GatewayConfig, GatewayConfigError, HealthCfg, Match, Member, Pool, Rule,
};

use arc_swap::ArcSwap;
use cache::{CacheKey, ResponseCache};
use health::{CircuitBreaker, Outcome as CbOutcome};
use parking_lot::Mutex;
use router::Swrr;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// A description of the request being routed (borrowed; no allocation).
pub struct RequestDesc<'a> {
    /// "anthropic" | "openai" — fixed by the endpoint the client hit.
    pub wire: &'a str,
    pub model: &'a str,
    pub agent: Option<&'a str>,
    pub tags: &'a HashMap<String, String>,
    /// Upstream path, e.g. `/v1/messages`.
    pub path: &'a str,
    pub streaming: bool,
}

/// A concrete upstream to forward to: pool + member identity, resolved base URL,
/// and the per-member header overrides to apply (after stripping Spendwall
/// headers, before sending).
#[derive(Clone, Debug)]
pub struct Target {
    pub pool: String,
    pub member_idx: usize,
    pub base_url: String,
    pub headers: Vec<(String, String)>,
}

/// Routing decision for a request.
pub enum Route {
    /// Cache hit — serve directly, zero spend.
    CacheHit(CachedResponse),
    /// Forward to these ordered failover targets. An EMPTY vec means a rule
    /// matched but all members were unavailable -> caller returns 503.
    Forward(Vec<Target>),
    /// No rule matched -> caller uses existing single-upstream behavior.
    Default,
}

/// Outcome of a forward attempt, fed back to the circuit breaker via
/// [`GatewayState::record`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Ok,
    Fail,
}

impl From<Outcome> for CbOutcome {
    fn from(o: Outcome) -> Self {
        match o {
            Outcome::Ok => CbOutcome::Ok,
            Outcome::Fail => CbOutcome::Fail,
        }
    }
}

/// Live status of a pool, for the panel.
pub struct PoolStatus {
    pub name: String,
    pub wire: String,
    pub members: Vec<MemberStatus>,
}

/// Live status of one member, for the panel.
pub struct MemberStatus {
    pub base_url: String,
    pub weight: u32,
    /// "closed" | "open" | "half_open".
    pub state: String,
}

/// Response-cache runtime counters, for the panel. `None` (via
/// [`GatewayState::cache_stats`]) when no pool opts into caching, so the panel
/// renders "caching disabled" rather than a misleading row of zeros.
pub struct CacheStats {
    pub entries: u64,
    pub hits: u64,
    pub misses: u64,
    pub hit_rate: f64,
}

/// Per-pool runtime routing/health state: the SWRR weights and one circuit
/// breaker per member, both behind a single `parking_lot::Mutex`.
struct PoolRuntime {
    swrr: Swrr,
    breakers: Vec<CircuitBreaker>,
}

impl PoolRuntime {
    fn new(pool: &Pool) -> Self {
        let n = pool.members.len();
        let breakers = (0..n)
            .map(|_| CircuitBreaker::new(pool.health.fail_threshold, pool.health.open_secs))
            .collect();
        Self {
            swrr: Swrr::new(n),
            breakers,
        }
    }
}

/// The gateway's owned state: hot-swappable config, per-pool runtime, an
/// optional response cache, and the shared pooled reqwest client.
pub struct GatewayState {
    config: ArcSwap<GatewayConfig>,
    /// Per-pool runtime keyed by pool name. Behind a Mutex so reload can
    /// reconcile it atomically with the config swap.
    runtimes: Mutex<HashMap<String, PoolRuntime>>,
    cache: Option<ResponseCache>,
    client: reqwest::Client,
}

impl GatewayState {
    /// Load from `gateway.toml`. A missing file yields an inert default state.
    pub fn load(gateway_toml_path: &Path) -> Result<Self, GatewayConfigError> {
        let cfg = GatewayConfig::load_from_path(gateway_toml_path)?;
        Ok(Self::from_config(cfg))
    }

    /// Build directly from a (pre-validated or test) config.
    pub fn from_config(cfg: GatewayConfig) -> Self {
        let runtimes = cfg
            .pools
            .iter()
            .map(|p| (p.name.clone(), PoolRuntime::new(p)))
            .collect();
        // The cache is only ever consulted by pools with cache=true; we always
        // build it (cheap, bounded) so per-pool toggles need no reconstruction.
        let cache = Some(ResponseCache::new(&cfg.cache));
        // Match the legacy single-upstream client's 60s per-request timeout so
        // the failover path has the same deadline. Without it the shared client
        // had no timeout — a hung upstream would stall the request indefinitely.
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config: ArcSwap::from_pointee(cfg),
            runtimes: Mutex::new(runtimes),
            cache,
            client,
        }
    }

    /// The shared, connection-pooling client the proxy forwards through.
    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Route a request. Returns [`Route::Default`] when no rule matches,
    /// [`Route::CacheHit`] when the matched (cacheable) pool has the response,
    /// or [`Route::Forward`] with the ordered failover targets (possibly empty
    /// if all members are circuit-open).
    pub async fn route(&self, desc: &RequestDesc<'_>, body: &[u8]) -> Route {
        let cfg = self.config.load();
        let pool_name = match router::resolve_pool(&cfg, desc.wire, desc.model, desc.agent, desc.tags)
        {
            Some(name) => name.to_string(),
            None => return Route::Default,
        };
        let pool = match cfg.pools.iter().find(|p| p.name == pool_name) {
            Some(p) => p,
            None => return Route::Default,
        };

        // Cache check: only when this pool opts in AND the request is
        // non-streaming. A cache error/miss simply falls through to forwarding.
        if pool.cache && !desc.streaming {
            if let Some(cache) = &self.cache {
                let key = CacheKey {
                    wire: desc.wire.to_string(),
                    path: desc.path.to_string(),
                    model: desc.model.to_string(),
                    body: body.to_vec(),
                };
                if let Some(resp) = cache.get(&key).await {
                    return Route::CacheHit(resp);
                }
            }
        }

        // LB + failover ordering over currently-available members.
        //
        // Re-read the config snapshot UNDER the runtimes lock so the member count
        // and weights are consistent with the per-pool breaker Vec. `reload`
        // stores the config while holding this same lock, so a concurrent
        // pool-shrink can never skew the two and index a truncated breaker Vec
        // out of bounds (which, under `panic = "abort"`, would crash the daemon).
        let mut guard = self.runtimes.lock();
        let cfg = self.config.load();
        let pool = match cfg.pools.iter().find(|p| p.name == pool_name) {
            Some(p) => p,
            None => return Route::Default, // pool removed by a concurrent reload
        };
        let rt = match guard.get_mut(&pool_name) {
            Some(rt) => rt,
            None => return Route::Default,
        };
        // With the consistent snapshot these lengths are equal; bound by the min
        // and use `.get` anyway so any future invariant slip degrades to a
        // dropped member rather than a panic on this hot path.
        let n = pool.members.len().min(rt.breakers.len());
        let weights: Vec<u32> = pool.members.iter().take(n).map(|m| m.weight).collect();
        let available: Vec<usize> = (0..n).filter(|&i| rt.breakers[i].is_available()).collect();
        if available.is_empty() {
            // Rule matched but everything is open -> caller returns 503.
            return Route::Forward(Vec::new());
        }
        let primary = match rt.swrr.pick(&available, &weights) {
            Some(p) => p,
            None => return Route::Forward(Vec::new()),
        };
        let order = router::failover_order(primary, &available, &weights);
        drop(guard);

        let targets = order
            .into_iter()
            .filter_map(|i| {
                pool.members.get(i).map(|m| Target {
                    pool: pool_name.clone(),
                    member_idx: i,
                    base_url: m.base_url.clone(),
                    headers: m.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                })
            })
            .collect();
        Route::Forward(targets)
    }

    /// Feed a forward/probe outcome back into a member's circuit breaker.
    pub fn record(&self, pool: &str, member_idx: usize, outcome: Outcome) {
        let mut guard = self.runtimes.lock();
        if let Some(rt) = guard.get_mut(pool) {
            if let Some(cb) = rt.breakers.get_mut(member_idx) {
                cb.record(outcome.into());
            }
        }
    }

    /// Store a response IF the matched pool has `cache=true`, the request is
    /// non-streaming, and the response is 2xx. Otherwise a no-op.
    pub async fn maybe_store(&self, desc: &RequestDesc<'_>, body: &[u8], resp: &CachedResponse) {
        if desc.streaming {
            return;
        }
        if !(200..300).contains(&resp.status) {
            return;
        }
        let cfg = self.config.load();
        let pool_name =
            match router::resolve_pool(&cfg, desc.wire, desc.model, desc.agent, desc.tags) {
                Some(name) => name,
                None => return,
            };
        let cacheable = cfg
            .pools
            .iter()
            .find(|p| p.name == pool_name)
            .map(|p| p.cache)
            .unwrap_or(false);
        if !cacheable {
            return;
        }
        if let Some(cache) = &self.cache {
            let key = CacheKey {
                wire: desc.wire.to_string(),
                path: desc.path.to_string(),
                model: desc.model.to_string(),
                body: body.to_vec(),
            };
            cache.store(key, resp.clone()).await;
        }
    }

    /// Snapshot of every pool's live member health, for the panel.
    pub fn pools_status(&self) -> Vec<PoolStatus> {
        let cfg = self.config.load();
        let mut guard = self.runtimes.lock();
        cfg.pools
            .iter()
            .map(|p| {
                let members = p
                    .members
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let state = guard
                            .get_mut(&p.name)
                            .and_then(|rt| rt.breakers.get_mut(i))
                            .map(|cb| cb.state().as_str().to_string())
                            .unwrap_or_else(|| "closed".to_string());
                        MemberStatus {
                            base_url: m.base_url.clone(),
                            weight: m.weight,
                            state,
                        }
                    })
                    .collect();
                PoolStatus {
                    name: p.name.clone(),
                    wire: p.wire.clone(),
                    members,
                }
            })
            .collect()
    }

    /// A snapshot of the current config (for a panel GET).
    pub fn config(&self) -> GatewayConfig {
        GatewayConfig::clone(&self.config.load())
    }

    /// Response-cache counters for the panel. Returns `None` when no pool opts
    /// into caching (so the panel shows "caching disabled" rather than zeros).
    pub fn cache_stats(&self) -> Option<CacheStats> {
        let cfg = self.config.load();
        if !cfg.pools.iter().any(|p| p.cache) {
            return None;
        }
        let c = self.cache.as_ref()?;
        let hits = c.hits();
        let misses = c.misses();
        let total = hits + misses;
        let hit_rate = if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        };
        Some(CacheStats {
            entries: c.entry_count(),
            hits,
            misses,
            hit_rate,
        })
    }

    /// Validate + hot-swap the config, reconciling per-pool runtime state: drop
    /// runtimes for pools/members no longer present, keep surviving ones (so a
    /// member's circuit state and SWRR position persist across reloads when its
    /// pool still exists).
    pub fn reload(&self, new: GatewayConfig) -> Result<(), GatewayConfigError> {
        new.validate()?;
        // Hold the runtimes lock across BOTH the per-pool reconcile AND the
        // config store, so a concurrent `route()` (which locks runtimes, then
        // reads the config under that lock) can never observe a config whose
        // member count disagrees with the per-pool breaker Vec — the skew that
        // would otherwise index a truncated breaker out of bounds.
        let mut guard = self.runtimes.lock();
        // Drop runtimes for pools that disappeared.
        let keep: std::collections::HashSet<&str> =
            new.pools.iter().map(|p| p.name.as_str()).collect();
        guard.retain(|name, _| keep.contains(name.as_str()));
        // Add new pools; resize SWRR for pools whose member count changed.
        for p in &new.pools {
            match guard.get_mut(&p.name) {
                Some(rt) => {
                    let n = p.members.len();
                    rt.swrr.resize(n);
                    // Keep surviving breakers; (re)build to match member count.
                    // Existing entries at the same index are kept; extra ones
                    // dropped; new ones start Closed.
                    if rt.breakers.len() > n {
                        rt.breakers.truncate(n);
                    } else {
                        while rt.breakers.len() < n {
                            rt.breakers.push(CircuitBreaker::new(
                                p.health.fail_threshold,
                                p.health.open_secs,
                            ));
                        }
                    }
                }
                None => {
                    guard.insert(p.name.clone(), PoolRuntime::new(p));
                }
            }
        }
        // Store the new config WHILE still holding the runtimes lock, then drop
        // the guard — any `route()` that locks the runtimes sees a config/runtime
        // pair from the same era.
        self.config.store(Arc::new(new));
        Ok(())
    }

    /// Spawn one background probe task per pool with `health.active = true`.
    ///
    // ponytail: probes are started ONCE at construction and are NOT
    // reconfigured on `reload` — to change `health.active`/`interval_secs`/
    // `probe_path`, restart the process. This is the known ceiling; the
    // testable logic is the circuit breaker, not the (thin) probe task.
    pub fn spawn_health_probes(self: &Arc<Self>) {
        let cfg = self.config.load();
        for pool in cfg.pools.iter() {
            if !pool.health.active {
                continue;
            }
            let this = Arc::clone(self);
            let pool_name = pool.name.clone();
            let probe_path = pool.health.probe_path.clone();
            let interval = pool.health.interval_secs.max(1);
            let members: Vec<String> = pool.members.iter().map(|m| m.base_url.clone()).collect();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(interval));
                loop {
                    tick.tick().await;
                    for (idx, base_url) in members.iter().enumerate() {
                        let url = format!(
                            "{}{}",
                            base_url.trim_end_matches('/'),
                            &probe_path
                        );
                        let outcome = match this
                            .client
                            .get(&url)
                            .timeout(Duration::from_secs(5))
                            .send()
                            .await
                        {
                            Ok(resp) if resp.status().is_success() => Outcome::Ok,
                            _ => Outcome::Fail,
                        };
                        this.record(&pool_name, idx, outcome);
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CacheCfg, HealthCfg, Member, Pool, Rule};

    fn member(url: &str, weight: u32) -> Member {
        Member {
            base_url: url.into(),
            weight,
            headers: HashMap::new(),
        }
    }

    fn pool_with(name: &str, cache: bool, members: Vec<Member>, fail_threshold: u32) -> Pool {
        Pool {
            name: name.into(),
            wire: "anthropic".into(),
            cache,
            members,
            health: HealthCfg {
                fail_threshold,
                ..HealthCfg::default()
            },
        }
    }

    fn rule_to(pool: &str, model: Option<&str>) -> Rule {
        Rule {
            matcher: Match {
                model: model.map(|s| s.to_string()),
                agent: None,
                tag: HashMap::new(),
            },
            pool: pool.into(),
        }
    }

    fn desc<'a>(
        wire: &'a str,
        model: &'a str,
        path: &'a str,
        streaming: bool,
        tags: &'a HashMap<String, String>,
    ) -> RequestDesc<'a> {
        RequestDesc {
            wire,
            model,
            agent: None,
            tags,
            path,
            streaming,
        }
    }

    #[tokio::test]
    async fn no_config_is_default_route() {
        let gw = GatewayState::from_config(GatewayConfig::default());
        let tags = HashMap::new();
        let d = desc("anthropic", "claude-opus-4", "/v1/messages", false, &tags);
        assert!(matches!(gw.route(&d, b"{}").await, Route::Default));
    }

    #[tokio::test]
    async fn unmatched_request_is_default() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("claude-*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        let tags = HashMap::new();
        let d = desc("anthropic", "gpt-4", "/v1/messages", false, &tags);
        assert!(matches!(gw.route(&d, b"{}").await, Route::Default));
    }

    #[tokio::test]
    async fn matched_request_forwards_with_targets() {
        let cfg = GatewayConfig {
            pools: vec![pool_with(
                "p",
                false,
                vec![member("https://a", 3), member("https://b", 1)],
                3,
            )],
            rules: vec![rule_to("p", Some("claude-*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        let tags = HashMap::new();
        let d = desc("anthropic", "claude-opus-4", "/v1/messages", false, &tags);
        match gw.route(&d, b"{}").await {
            Route::Forward(targets) => {
                assert_eq!(targets.len(), 2, "both members in failover order");
                assert_eq!(targets[0].pool, "p");
                // SWRR first pick with weights [3,1] is member 0.
                assert_eq!(targets[0].member_idx, 0);
                assert_eq!(targets[0].base_url, "https://a");
            }
            _ => panic!("expected Forward"),
        }
    }

    #[tokio::test]
    async fn all_open_yields_empty_forward() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 1)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        // One failure (threshold 1) opens the only member.
        gw.record("p", 0, Outcome::Fail);
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
        match gw.route(&d, b"{}").await {
            Route::Forward(targets) => assert!(targets.is_empty(), "all members open -> empty"),
            _ => panic!("expected empty Forward"),
        }
    }

    #[tokio::test]
    async fn record_recovers_and_routes_again() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 1)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        gw.record("p", 0, Outcome::Fail); // open
        gw.record("p", 0, Outcome::Ok); // close again
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
        match gw.route(&d, b"{}").await {
            Route::Forward(t) => assert_eq!(t.len(), 1),
            _ => panic!("expected Forward"),
        }
    }

    #[tokio::test]
    async fn cache_hit_after_store_for_cache_pool() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", true, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
        let body = b"{\"q\":1}";

        // First route: miss -> Forward.
        assert!(matches!(gw.route(&d, body).await, Route::Forward(_)));

        let resp = CachedResponse {
            status: 200,
            headers: vec![],
            body: b"cached".to_vec(),
        };
        gw.maybe_store(&d, body, &resp).await;

        // Second route: hit.
        match gw.route(&d, body).await {
            Route::CacheHit(r) => assert_eq!(r.body, b"cached"),
            _ => panic!("expected CacheHit"),
        }
    }

    #[tokio::test]
    async fn streaming_bypasses_cache() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", true, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", true, &tags);
        let body = b"{}";
        let resp = CachedResponse {
            status: 200,
            headers: vec![],
            body: b"x".to_vec(),
        };
        // Streaming store is a no-op.
        gw.maybe_store(&d, body, &resp).await;
        // Streaming route never checks cache -> Forward, not CacheHit.
        assert!(matches!(gw.route(&d, body).await, Route::Forward(_)));
    }

    #[tokio::test]
    async fn non_cache_pool_does_not_store() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
        let body = b"{}";
        let resp = CachedResponse {
            status: 200,
            headers: vec![],
            body: b"x".to_vec(),
        };
        gw.maybe_store(&d, body, &resp).await;
        // Pool has cache=false -> never a CacheHit.
        assert!(matches!(gw.route(&d, body).await, Route::Forward(_)));
    }

    #[tokio::test]
    async fn non_2xx_not_stored() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", true, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
        let body = b"{}";
        let resp = CachedResponse {
            status: 500,
            headers: vec![],
            body: b"err".to_vec(),
        };
        gw.maybe_store(&d, body, &resp).await;
        assert!(matches!(gw.route(&d, body).await, Route::Forward(_)));
    }

    #[tokio::test]
    async fn pools_status_reflects_breaker_state() {
        let cfg = GatewayConfig {
            pools: vec![pool_with(
                "p",
                false,
                vec![member("https://a", 2), member("https://b", 1)],
                1,
            )],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        gw.record("p", 0, Outcome::Fail); // open member 0
        let status = gw.pools_status();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].name, "p");
        assert_eq!(status[0].members[0].state, "open");
        assert_eq!(status[0].members[0].weight, 2);
        assert_eq!(status[0].members[1].state, "closed");
    }

    #[tokio::test]
    async fn config_snapshot_round_trips() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg.clone());
        assert_eq!(gw.config(), cfg);
    }

    #[tokio::test]
    async fn reload_validates_and_swaps() {
        let gw = GatewayState::from_config(GatewayConfig::default());
        // Invalid: dangling rule pool.
        let bad = GatewayConfig {
            pools: vec![],
            rules: vec![rule_to("ghost", Some("*"))],
            cache: CacheCfg::default(),
        };
        assert!(gw.reload(bad).is_err());

        // Valid swap.
        let good = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        gw.reload(good.clone()).unwrap();
        assert_eq!(gw.config(), good);
        // Routing works after reload.
        let tags = HashMap::new();
        let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
        assert!(matches!(gw.route(&d, b"{}").await, Route::Forward(_)));
    }

    #[tokio::test]
    async fn reload_keeps_surviving_pool_breaker_state() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 1)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        gw.record("p", 0, Outcome::Fail); // open member 0

        // Reload with the same pool present (plus an unrelated pool).
        let next = GatewayConfig {
            pools: vec![
                pool_with("p", false, vec![member("https://a", 1)], 1),
                pool_with("q", false, vec![member("https://c", 1)], 3),
            ],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        gw.reload(next).unwrap();
        let status = gw.pools_status();
        let p = status.iter().find(|s| s.name == "p").unwrap();
        // Surviving pool's open breaker is preserved across reload.
        assert_eq!(p.members[0].state, "open");
    }

    #[tokio::test]
    async fn reload_drops_removed_pool_runtime() {
        let cfg = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 3)],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        let gw = GatewayState::from_config(cfg);
        // Replace with a completely different pool set.
        let next = GatewayConfig {
            pools: vec![pool_with("q", false, vec![member("https://c", 1)], 3)],
            rules: vec![],
            cache: CacheCfg::default(),
        };
        gw.reload(next).unwrap();
        let status = gw.pools_status();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].name, "q");
    }

    // Regression: a pool-shrinking reload concurrent with in-flight route()
    // calls must never index a truncated breaker Vec out of bounds. Before the
    // config-store-under-lock fix this panicked within ~0.5s (and, with
    // panic=abort in release, crashed the whole daemon). Asserts every task
    // joins Ok — a panic in any router task surfaces as a join error here.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn reload_shrink_concurrent_with_route_never_panics() {
        use std::sync::Arc;
        let big = GatewayConfig {
            pools: vec![pool_with(
                "p",
                false,
                vec![
                    member("https://a", 1),
                    member("https://b", 1),
                    member("https://c", 1),
                    member("https://d", 1),
                ],
                3,
            )],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let small = GatewayConfig {
            pools: vec![pool_with("p", false, vec![member("https://a", 1)], 3)],
            rules: vec![rule_to("p", Some("*"))],
            cache: CacheCfg::default(),
        };
        let gw = Arc::new(GatewayState::from_config(big.clone()));

        let reloader = {
            let gw = gw.clone();
            tokio::spawn(async move {
                for i in 0..3000 {
                    let next = if i % 2 == 0 { small.clone() } else { big.clone() };
                    let _ = gw.reload(next);
                    tokio::task::yield_now().await;
                }
            })
        };
        let mut routers = Vec::new();
        for _ in 0..6 {
            let gw = gw.clone();
            routers.push(tokio::spawn(async move {
                let tags = HashMap::new();
                for _ in 0..3000 {
                    let d = desc("anthropic", "claude", "/v1/messages", false, &tags);
                    let _ = gw.route(&d, b"{}").await;
                }
            }));
        }
        reloader.await.expect("reloader task panicked");
        for r in routers {
            r.await.expect("router task panicked (config/runtime skew?)");
        }
    }
}
