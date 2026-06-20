//! Opt-in, in-memory response cache (moka). The ONE component that stores
//! response content — so it is off by default, in-memory only, never persisted,
//! and never routed through audit / SpendEvent / metrics.
//!
//! The cache key is the content tuple `(wire, path, model, body)` used directly
//! as the moka key. moka hashes it internally but retains the full key for
//! equality, so a hash collision can never serve the wrong response — no digest,
//! no `blake3` dep; the stdlib `Hash`/`Eq` derive does the job. The cache is
//! shared across callers by design: a response is a deterministic function of
//! its (shared) input, and the input is supplied by whoever asks. Memory is
//! bounded by `max_entries` (the body lives in the key, so a large body counts
//! against that bound).

use crate::config::CacheCfg;
use moka::future::Cache;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Exact-match key for a cacheable request.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CacheKey {
    pub wire: String,
    pub path: String,
    pub model: String,
    pub body: Vec<u8>,
}

/// A stored upstream response: status + filtered headers + body bytes.
#[derive(Clone, Debug)]
pub struct CachedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Bounded, TTL'd, concurrency-correct in-memory cache plus hit/miss counters.
pub struct ResponseCache {
    cache: Cache<CacheKey, CachedResponse>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl ResponseCache {
    /// Build the cache from `CacheCfg` (max entries + TTL). Constructed once in
    /// `GatewayState`.
    pub fn new(cfg: &CacheCfg) -> Self {
        let cache = Cache::builder()
            .max_capacity(cfg.max_entries)
            .time_to_live(Duration::from_secs(cfg.ttl_secs))
            .build();
        Self {
            cache,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// Look up a cached response, recording a hit or miss. A miss returns
    /// `None`; the cache never fails a request.
    pub async fn get(&self, key: &CacheKey) -> Option<CachedResponse> {
        match self.cache.get(key).await {
            Some(v) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(v)
            }
            None => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Store a response. Callers are responsible for the cacheability gate
    /// (pool cache=true, non-streaming, 2xx) — this just inserts.
    pub async fn store(&self, key: CacheKey, resp: CachedResponse) {
        self.cache.insert(key, resp).await;
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    /// Approximate live entry count. moka's `entry_count` may lag behind
    /// pending eviction/insertion tasks; this is a best-effort stat for the
    /// panel, not an exact gauge.
    pub fn entry_count(&self) -> u64 {
        self.cache.entry_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(body: &str) -> CacheKey {
        CacheKey {
            wire: "anthropic".into(),
            path: "/v1/messages".into(),
            model: "claude-opus-4".into(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn resp() -> CachedResponse {
        CachedResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: b"{\"ok\":true}".to_vec(),
        }
    }

    #[tokio::test]
    async fn miss_then_hit() {
        let c = ResponseCache::new(&CacheCfg::default());
        let k = key("hello");
        assert!(c.get(&k).await.is_none());
        assert_eq!(c.misses(), 1);
        assert_eq!(c.hits(), 0);

        c.store(k.clone(), resp()).await;
        let got = c.get(&k).await.expect("should hit");
        assert_eq!(got.status, 200);
        assert_eq!(got.body, b"{\"ok\":true}");
        assert_eq!(c.hits(), 1);
        assert_eq!(c.misses(), 1);
    }

    #[tokio::test]
    async fn key_stability_same_inputs_same_slot() {
        let c = ResponseCache::new(&CacheCfg::default());
        c.store(key("payload"), resp()).await;
        // A freshly-constructed key with identical fields must hit.
        assert!(c.get(&key("payload")).await.is_some());
        // A different body must miss.
        assert!(c.get(&key("other")).await.is_none());
    }

    #[tokio::test]
    async fn ttl_expiry() {
        let cfg = CacheCfg {
            max_entries: 100,
            ttl_secs: 1,
        };
        let c = ResponseCache::new(&cfg);
        let k = key("ttl");
        c.store(k.clone(), resp()).await;
        assert!(c.get(&k).await.is_some());
        // Advance past the 1s TTL.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(c.get(&k).await.is_none(), "entry should have expired");
    }

    #[tokio::test]
    async fn distinct_keys_coexist() {
        let c = ResponseCache::new(&CacheCfg::default());
        c.store(key("a"), resp()).await;
        c.store(key("b"), resp()).await;
        assert!(c.get(&key("a")).await.is_some());
        assert!(c.get(&key("b")).await.is_some());
    }
}
