//! In-memory, thread-safe request/token rate limiter (RPM/TPM).
//!
//! The sibling of the spend-caps engine: where caps limit *cents* over rolling
//! / calendar windows, this limits *request count* and *token count* over a
//! short sliding window. It reuses the same [`ScopePredicate`] / [`ScopeAxes`]
//! machinery — a rule binds to a request iff every non-`None` predicate axis
//! matches — and the same "most-restrictive-wins" rule: any matching rule that
//! would be exceeded denies the whole request.
//!
//! ## Algorithm — sliding-window timestamp log
//!
//! Each `(rule id, scope-instance key)` pair owns a `VecDeque` of `(timestamp,
//! tokens)` samples, one per admitted request. On `check`, samples older than
//! `now - window_secs` are pruned, then the surviving request count and token
//! sum are compared against the rule's `max_requests` / `max_tokens`. Adding
//! one request (and its estimated tokens) must not exceed either limit. This is
//! the exact sliding window (no fixed-window boundary burst), at the cost of
//! O(window) memory per active key — bounded below.
//!
//! ## Why scope-instance keys (not just the rule id)
//!
//! A rule scoped to `key_id` only (no other axes) should limit *each key
//! independently* — 100 rpm per key, not 100 rpm shared across all keys. So the
//! limiter state is keyed by the rule id PLUS the concrete values of whichever
//! axes the rule's predicate actually constrains (see [`scope_instance_key`]).
//! A fully-global rule (no constrained axes) collapses to a single bucket.
//!
//! ## Memory bounding
//!
//! Two mechanisms keep memory bounded:
//! - Per-bucket: expired samples are pruned on every `check` and `record`, so a
//!   bucket holds at most `max_requests` (or one window's worth of) samples.
//! - Across buckets: [`RateLimiter::prune_idle`] drops buckets whose newest
//!   sample is older than the window, so keys that go quiet are reclaimed. The
//!   daemon calls this on a periodic tick.

use crate::ratelimits_file::RateLimit;
use parking_lot::Mutex;
use spendwall_core::{ScopeAxes, ScopePredicate};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

/// Which limit a rule tripped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    Requests,
    Tokens,
}

impl LimitKind {
    /// Stable wire token for the structured error / audit row.
    pub fn as_str(&self) -> &'static str {
        match self {
            LimitKind::Requests => "requests",
            LimitKind::Tokens => "tokens",
        }
    }
}

/// Outcome of a [`RateLimiter::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateLimitDecision {
    /// No matching rule would be exceeded; the request was recorded.
    Allowed,
    /// A matching rule would be exceeded. Carries the offending rule id, which
    /// limit tripped, and a best-effort `Retry-After` hint in whole seconds —
    /// the time until the oldest in-window sample for that bucket expires.
    Denied { id: String, which: LimitKind, retry_after_secs: u64 },
}

impl RateLimitDecision {
    pub fn is_denied(&self) -> bool {
        matches!(self, RateLimitDecision::Denied { .. })
    }
}

/// One sliding-window sample: when the request was admitted and how many tokens
/// it counted for. `Instant` (monotonic) rather than wall-clock so window math
/// is immune to clock steps; tests inject an explicit `now`.
#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Instant,
    tokens: u64,
}

/// A single sliding window for one `(rule, scope-instance)` bucket.
#[derive(Debug, Default)]
struct Bucket {
    samples: VecDeque<Sample>,
}

impl Bucket {
    /// Drop samples at or before `cutoff`. `cutoff = now - window`.
    fn prune(&mut self, cutoff: Instant) {
        while let Some(front) = self.samples.front() {
            if front.at <= cutoff {
                self.samples.pop_front();
            } else {
                break;
            }
        }
    }

    fn req_count(&self) -> u64 {
        self.samples.len() as u64
    }

    fn token_sum(&self) -> u64 {
        self.samples.iter().map(|s| s.tokens).sum()
    }

    /// Seconds until the oldest in-window sample expires (i.e. until one slot /
    /// the oldest tokens free up). 0 if empty. Rounded up so a client that
    /// retries after the hint is guaranteed past the boundary.
    fn retry_after_secs(&self, now: Instant, window: std::time::Duration) -> u64 {
        match self.samples.front() {
            None => 0,
            Some(front) => {
                let expires_at = front.at + window;
                if expires_at <= now {
                    0
                } else {
                    let remaining = expires_at - now;
                    // ceil to whole seconds
                    remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
                }
            }
        }
    }
}

/// Compute the scope-instance key for a rule against a concrete request. Any
/// axis the rule's predicate *names* (`Some(_)`, including the `"*"` wildcard)
/// carries the request's concrete value into the key, so a rule scoped to
/// `key_id = "*"` buckets *per key* (match any key, but partition the window by
/// the concrete key), while a global rule (no named axes) shares one bucket. A
/// concrete value like `key_id = "k1"` is already filtered to that key by
/// `matches`, so adding it to the key is harmless and keeps the bucket id
/// self-describing.
///
/// Tags are folded in sorted order for a deterministic key. The leading rule id
/// disambiguates buckets across rules.
fn scope_instance_key(id: &str, pred: &ScopePredicate, axes: &ScopeAxes) -> String {
    let mut parts: Vec<String> = vec![format!("id={id}")];
    let constrains = |v: &Option<String>| v.is_some();
    if constrains(&pred.agent_id) {
        parts.push(format!("agent={}", axes.agent_id));
    }
    if constrains(&pred.provider) {
        parts.push(format!("provider={}", axes.provider));
    }
    if constrains(&pred.model_glob) {
        // A model_glob like "claude-*" matches many models; key on the concrete
        // model so each distinct model gets its own bucket. (A glob shared
        // across models would otherwise lump them together — surprising for a
        // per-model rate limit.)
        parts.push(format!("model={}", axes.model));
    }
    if constrains(&pred.app) {
        parts.push(format!("app={}", axes.app.as_deref().unwrap_or("")));
    }
    if constrains(&pred.key_id) {
        parts.push(format!("key={}", axes.key_id.as_deref().unwrap_or("")));
    }
    if !pred.tags.is_empty() {
        let mut tag_keys: Vec<&String> = pred.tags.keys().collect();
        tag_keys.sort();
        for k in tag_keys {
            parts.push(format!("tag:{k}={}", axes.tags.get(k).map(String::as_str).unwrap_or("")));
        }
    }
    parts.join("|")
}

/// A rule that matched the current request, snapshotted out of the locked rule
/// set so the bucket map can be borrowed mutably while we evaluate it. Avoids a
/// 5-tuple (clippy `type_complexity`) and keeps the two evaluation passes
/// readable.
struct MatchedRule {
    id: String,
    pred: ScopePredicate,
    max_requests: Option<u64>,
    max_tokens: Option<u64>,
    window: std::time::Duration,
}

/// Thread-safe sliding-window rate limiter. Holds an immutable snapshot of the
/// configured rules plus the per-bucket window state behind one [`Mutex`]. The
/// rule set is swapped wholesale on hot-reload via [`RateLimiter::replace_rules`];
/// buckets for rules that survive (same id) keep their windows, others are
/// dropped.
pub struct RateLimiter {
    inner: Mutex<Inner>,
}

struct Inner {
    rules: Vec<RateLimit>,
    buckets: HashMap<String, Bucket>,
}

impl RateLimiter {
    /// Construct with an initial rule set (may be empty = no limits).
    pub fn new(rules: Vec<RateLimit>) -> Self {
        Self { inner: Mutex::new(Inner { rules, buckets: HashMap::new() }) }
    }

    /// Number of configured rules. For diagnostics / the read-only UI feed.
    pub fn rule_count(&self) -> usize {
        self.inner.lock().rules.len()
    }

    /// Owned snapshot of the configured rules (for the read-only panel feed).
    pub fn rules_snapshot(&self) -> Vec<RateLimit> {
        self.inner.lock().rules.clone()
    }

    /// Swap the rule set (hot-reload). Buckets whose owning rule id no longer
    /// exists are dropped so stale windows don't linger; surviving rules keep
    /// their windows by id prefix.
    pub fn replace_rules(&self, rules: Vec<RateLimit>) {
        let mut inner = self.inner.lock();
        let live: std::collections::HashSet<String> = rules.iter().map(|r| r.id.clone()).collect();
        inner.buckets.retain(|key, _| {
            // bucket keys begin with "id=<rule id>|..." or are exactly "id=<rule id>".
            key.strip_prefix("id=")
                .map(|rest| {
                    let id = rest.split('|').next().unwrap_or(rest);
                    live.contains(id)
                })
                .unwrap_or(false)
        });
        inner.rules = rules;
    }

    /// Evaluate every matching rule against this request at instant `now`. If
    /// adding one request would exceed any rule's `max_requests`, or adding
    /// `est_input_tokens + est_output_tokens` would exceed any rule's
    /// `max_tokens` within its window → `Denied` (most-restrictive-wins: the
    /// first matching rule that trips, in config order). On `Allowed` the
    /// request+tokens are recorded into every matching rule's bucket.
    ///
    /// `now` is explicit so callers (and tests) control the clock; production
    /// passes `Instant::now()`.
    pub fn check(
        &self,
        axes: &ScopeAxes,
        est_input_tokens: u64,
        est_output_tokens: u64,
        now: Instant,
    ) -> RateLimitDecision {
        let want_tokens = est_input_tokens.saturating_add(est_output_tokens);
        let mut inner = self.inner.lock();

        // Snapshot the matching rules so we can borrow `buckets` mutably below
        // without holding a borrow on `rules`.
        let matching: Vec<MatchedRule> = inner
            .rules
            .iter()
            .filter(|r| r.scope.matches(axes))
            .map(|r| MatchedRule {
                id: r.id.clone(),
                pred: r.scope.clone(),
                max_requests: r.max_requests,
                max_tokens: r.max_tokens,
                window: std::time::Duration::from_secs(r.window_secs),
            })
            .collect();

        // First pass: would any matching rule be exceeded? Prune as we go so
        // the count/sum reflect only in-window samples. We do NOT record yet —
        // a deny must not consume budget on the rules that *would* have allowed.
        for MatchedRule { id, pred, max_requests: max_req, max_tokens: max_tok, window } in &matching {
            let key = scope_instance_key(id, pred, axes);
            let bucket = inner.buckets.entry(key).or_default();
            let cutoff = now.checked_sub(*window).unwrap_or(now);
            bucket.prune(cutoff);
            if let Some(mr) = max_req {
                if bucket.req_count() + 1 > *mr {
                    return RateLimitDecision::Denied {
                        id: id.clone(),
                        which: LimitKind::Requests,
                        retry_after_secs: bucket.retry_after_secs(now, *window),
                    };
                }
            }
            if let Some(mt) = max_tok {
                if bucket.token_sum().saturating_add(want_tokens) > *mt {
                    return RateLimitDecision::Denied {
                        id: id.clone(),
                        which: LimitKind::Tokens,
                        retry_after_secs: bucket.retry_after_secs(now, *window),
                    };
                }
            }
        }

        // Second pass: all matching rules admit — record the sample in each.
        for MatchedRule { id, pred, .. } in &matching {
            let key = scope_instance_key(id, pred, axes);
            let bucket = inner.buckets.entry(key).or_default();
            bucket.samples.push_back(Sample { at: now, tokens: want_tokens });
        }

        RateLimitDecision::Allowed
    }

    /// Drop buckets whose newest sample is older than the longest configured
    /// window (i.e. fully idle). Keeps total memory proportional to *active*
    /// scope instances, not the historical maximum. Cheap; the daemon calls it
    /// on a periodic tick. No-op when there are no rules.
    pub fn prune_idle(&self, now: Instant) {
        let mut inner = self.inner.lock();
        let max_window = inner.rules.iter().map(|r| r.window_secs).max().unwrap_or(0);
        if max_window == 0 {
            inner.buckets.clear();
            return;
        }
        let window = std::time::Duration::from_secs(max_window);
        let cutoff = now.checked_sub(window).unwrap_or(now);
        inner.buckets.retain(|_, b| b.samples.back().is_some_and(|s| s.at > cutoff));
    }

    /// Total live bucket count — for diagnostics / tests asserting pruning.
    pub fn bucket_count(&self) -> usize {
        self.inner.lock().buckets.len()
    }
}

#[cfg(test)]
#[path = "ratelimit_tests.rs"]
mod ratelimit_tests;
