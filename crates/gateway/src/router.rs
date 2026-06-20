//! Rule matching (glob + tag all-of, first-match-wins) and smooth weighted
//! round-robin (SWRR) load balancing over currently-available members.

use crate::config::{GatewayConfig, Match};
use std::collections::HashMap;

/// Anchored full-match glob supporting only `*` (matches any run, including
/// empty). Implemented by hand — no dependency.
///
/// Examples: `claude-*` matches `claude-opus-4` but not `gpt-4`; `*` matches
/// anything; `*turbo*` is a substring match; with no `*` it is exact equality.
pub fn glob_match(pattern: &str, s: &str) -> bool {
    // Split on '*'; the literal segments between/around stars must appear in
    // order. A leading/trailing empty segment relaxes the corresponding anchor.
    let parts: Vec<&str> = pattern.split('*').collect();

    // No '*' at all -> exact match.
    if parts.len() == 1 {
        return pattern == s;
    }

    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 {
            // First (non-empty) segment must be a prefix.
            if !s[pos..].starts_with(part) {
                return false;
            }
            pos += part.len();
        } else if i == parts.len() - 1 {
            // Last (non-empty) segment must be a suffix at/after current pos.
            if s.len() < pos || !s[pos..].ends_with(part) {
                return false;
            }
            // Ensure the suffix doesn't overlap already-consumed prefix.
            if s.len() - part.len() < pos {
                return false;
            }
        } else {
            // Middle segment: find it somewhere at/after pos.
            match s[pos..].find(part) {
                Some(idx) => pos += idx + part.len(),
                None => return false,
            }
        }
    }
    true
}

/// Whether a rule's matcher applies to a request, given the rule's resolved
/// `wire` (from its pool). All-of semantics on tags; `None`/absent fields are
/// wildcards.
pub fn matcher_matches(
    matcher: &Match,
    rule_wire: &str,
    req_wire: &str,
    model: &str,
    agent: Option<&str>,
    tags: &HashMap<String, String>,
) -> bool {
    if rule_wire != req_wire {
        return false;
    }
    if let Some(pat) = &matcher.model {
        if !glob_match(pat, model) {
            return false;
        }
    }
    if let Some(pat) = &matcher.agent {
        match agent {
            Some(a) if glob_match(pat, a) => {}
            _ => return false,
        }
    }
    for (k, v) in &matcher.tag {
        if tags.get(k).map(String::as_str) != Some(v.as_str()) {
            return false;
        }
    }
    true
}

/// Resolve a request to a pool name by first-match-wins over the config rules.
/// Returns `None` when no rule matches (caller uses `Route::Default`).
pub fn resolve_pool<'c>(
    cfg: &'c GatewayConfig,
    req_wire: &str,
    model: &str,
    agent: Option<&str>,
    tags: &HashMap<String, String>,
) -> Option<&'c str> {
    for rule in &cfg.rules {
        // Resolve the rule's wire via its pool (validated to exist at load).
        let pool_wire = cfg
            .pools
            .iter()
            .find(|p| p.name == rule.pool)
            .map(|p| p.wire.as_str())?;
        if matcher_matches(&rule.matcher, pool_wire, req_wire, model, agent, tags) {
            return Some(&rule.pool);
        }
    }
    None
}

/// Smooth weighted round-robin (nginx algorithm) selector for ONE pool. Holds
/// per-member running "current weights". Selection is restricted to the
/// available subset passed on each call.
#[derive(Debug)]
pub struct Swrr {
    /// One running weight per member, indexed by config member index.
    current: Vec<i64>,
}

impl Swrr {
    pub fn new(member_count: usize) -> Self {
        Self {
            current: vec![0; member_count],
        }
    }

    /// Keep the state in sync with a (possibly resized) member list on reload.
    pub fn resize(&mut self, member_count: usize) {
        self.current.resize(member_count, 0);
    }

    /// Pick the next member among `available` (member indices) given each
    /// member's configured `weight` (indexed by config member index).
    ///
    /// Returns the chosen member index, or `None` if `available` is empty.
    /// Standard nginx SWRR: each available member's current weight is increased
    /// by its effective weight; the max is selected and decremented by the
    /// total effective weight. Restricting to `available` each call means only
    /// the present subset accrues/decrements weight.
    pub fn pick(&mut self, available: &[usize], weights: &[u32]) -> Option<usize> {
        if available.is_empty() {
            return None;
        }
        let total: i64 = available.iter().map(|&i| weights[i] as i64).sum();
        let mut best: Option<usize> = None;
        let mut best_cw: i64 = i64::MIN;
        for &i in available {
            self.current[i] += weights[i] as i64;
            // Tie-break by config order: strict `>` keeps the earliest index.
            if self.current[i] > best_cw {
                best_cw = self.current[i];
                best = Some(i);
            }
        }
        if let Some(b) = best {
            self.current[b] -= total;
        }
        best
    }
}

/// Build the failover order for a pick: the SWRR-chosen primary first, then the
/// remaining available members by descending weight (ties broken by config
/// order). Deterministic given the SWRR state.
pub fn failover_order(primary: usize, available: &[usize], weights: &[u32]) -> Vec<usize> {
    let mut rest: Vec<usize> = available.iter().copied().filter(|&i| i != primary).collect();
    // Sort descending by weight; stable sort preserves config order on ties.
    rest.sort_by(|&a, &b| weights[b].cmp(&weights[a]));
    let mut order = Vec::with_capacity(available.len());
    order.push(primary);
    order.extend(rest);
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CacheCfg, HealthCfg, Member, Pool, Rule};

    // ---- glob_match ----

    #[test]
    fn glob_prefix() {
        assert!(glob_match("claude-*", "claude-opus-4"));
        assert!(glob_match("claude-*", "claude-"));
        assert!(!glob_match("claude-*", "gpt-4"));
        assert!(!glob_match("claude-*", "xclaude-1"));
    }

    #[test]
    fn glob_star_matches_anything() {
        assert!(glob_match("*", ""));
        assert!(glob_match("*", "anything-at-all"));
    }

    #[test]
    fn glob_substring() {
        assert!(glob_match("*turbo*", "gpt-4-turbo-preview"));
        assert!(glob_match("*turbo*", "turbo"));
        assert!(!glob_match("*turbo*", "gpt-4"));
    }

    #[test]
    fn glob_suffix() {
        assert!(glob_match("*-preview", "gpt-4-preview"));
        assert!(!glob_match("*-preview", "gpt-4-final"));
    }

    #[test]
    fn glob_exact_when_no_star() {
        assert!(glob_match("gpt-4", "gpt-4"));
        assert!(!glob_match("gpt-4", "gpt-4-turbo"));
        assert!(!glob_match("gpt-4", "gpt-"));
    }

    #[test]
    fn glob_multi_star() {
        assert!(glob_match("a*b*c", "axxbyyc"));
        assert!(glob_match("a*b*c", "abc"));
        assert!(!glob_match("a*b*c", "acb"));
    }

    // ---- rule resolution ----

    fn cfg_with_rules(pools: Vec<Pool>, rules: Vec<Rule>) -> GatewayConfig {
        GatewayConfig {
            pools,
            rules,
            cache: CacheCfg::default(),
        }
    }

    fn simple_pool(name: &str, wire: &str) -> Pool {
        Pool {
            name: name.into(),
            wire: wire.into(),
            cache: false,
            members: vec![Member {
                base_url: "https://x".into(),
                weight: 1,
                headers: HashMap::new(),
            }],
            health: HealthCfg::default(),
        }
    }

    #[test]
    fn first_match_wins() {
        let cfg = cfg_with_rules(
            vec![
                simple_pool("p1", "anthropic"),
                simple_pool("p2", "anthropic"),
            ],
            vec![
                Rule {
                    matcher: Match {
                        model: Some("claude-*".into()),
                        agent: None,
                        tag: HashMap::new(),
                    },
                    pool: "p1".into(),
                },
                Rule {
                    matcher: Match {
                        model: Some("*".into()),
                        agent: None,
                        tag: HashMap::new(),
                    },
                    pool: "p2".into(),
                },
            ],
        );
        let tags = HashMap::new();
        assert_eq!(
            resolve_pool(&cfg, "anthropic", "claude-opus-4", None, &tags),
            Some("p1")
        );
        // Falls through to the catch-all.
        assert_eq!(
            resolve_pool(&cfg, "anthropic", "something-else", None, &tags),
            Some("p2")
        );
    }

    #[test]
    fn wire_mismatch_skips_rule() {
        let cfg = cfg_with_rules(
            vec![simple_pool("p1", "anthropic")],
            vec![Rule {
                matcher: Match {
                    model: Some("*".into()),
                    agent: None,
                    tag: HashMap::new(),
                },
                pool: "p1".into(),
            }],
        );
        let tags = HashMap::new();
        // openai request, anthropic-wire pool -> no match.
        assert_eq!(resolve_pool(&cfg, "openai", "gpt-4", None, &tags), None);
        assert_eq!(
            resolve_pool(&cfg, "anthropic", "anything", None, &tags),
            Some("p1")
        );
    }

    #[test]
    fn tag_all_of_and_agent() {
        let mut tag = HashMap::new();
        tag.insert("env".to_string(), "prod".to_string());
        let cfg = cfg_with_rules(
            vec![simple_pool("p1", "anthropic")],
            vec![Rule {
                matcher: Match {
                    model: None,
                    agent: Some("batch-*".into()),
                    tag,
                },
                pool: "p1".into(),
            }],
        );

        let mut tags = HashMap::new();
        tags.insert("env".to_string(), "prod".to_string());
        tags.insert("region".to_string(), "eu".to_string());

        // All tag keys present + agent glob matches.
        assert_eq!(
            resolve_pool(&cfg, "anthropic", "m", Some("batch-1"), &tags),
            Some("p1")
        );
        // Agent missing -> no match.
        assert_eq!(resolve_pool(&cfg, "anthropic", "m", None, &tags), None);
        // Agent present but glob fails.
        assert_eq!(
            resolve_pool(&cfg, "anthropic", "m", Some("interactive"), &tags),
            None
        );
        // Required tag absent -> no match.
        let mut tags2 = HashMap::new();
        tags2.insert("region".to_string(), "eu".to_string());
        assert_eq!(
            resolve_pool(&cfg, "anthropic", "m", Some("batch-1"), &tags2),
            None
        );
    }

    #[test]
    fn no_rule_matches_returns_none() {
        let cfg = cfg_with_rules(
            vec![simple_pool("p1", "anthropic")],
            vec![Rule {
                matcher: Match {
                    model: Some("claude-*".into()),
                    agent: None,
                    tag: HashMap::new(),
                },
                pool: "p1".into(),
            }],
        );
        let tags = HashMap::new();
        assert_eq!(resolve_pool(&cfg, "anthropic", "gpt-4", None, &tags), None);
    }

    // ---- SWRR ----

    #[test]
    fn swrr_weights_3_1_distribution() {
        // Weights [3,1], both available, over 4 picks -> exact nginx sequence.
        let weights = [3u32, 1u32];
        let avail = [0usize, 1usize];
        let mut swrr = Swrr::new(2);
        let picks: Vec<usize> = (0..4).map(|_| swrr.pick(&avail, &weights).unwrap()).collect();
        // Classic nginx SWRR sequence for {a:3, b:1}: a, a, b, a
        assert_eq!(picks, vec![0, 0, 1, 0]);
        // 3:1 split.
        let a = picks.iter().filter(|&&i| i == 0).count();
        let b = picks.iter().filter(|&&i| i == 1).count();
        assert_eq!((a, b), (3, 1));
        // Over a full cycle the running weights return to zero (smoothness).
        // Sum of current weights is invariant at 0 after each full cycle.
    }

    #[test]
    fn swrr_skips_open_members() {
        // 3 members weight [1,1,1]; member 1 is "open" (excluded from avail).
        let weights = [1u32, 1u32, 1u32];
        let avail = [0usize, 2usize];
        let mut swrr = Swrr::new(3);
        for _ in 0..10 {
            let p = swrr.pick(&avail, &weights).unwrap();
            assert_ne!(p, 1, "open member must never be picked");
        }
    }

    #[test]
    fn swrr_uniform_weights_round_robin() {
        let weights = [1u32, 1u32];
        let avail = [0usize, 1usize];
        let mut swrr = Swrr::new(2);
        let picks: Vec<usize> = (0..4).map(|_| swrr.pick(&avail, &weights).unwrap()).collect();
        // Uniform weights -> alternating.
        assert_eq!(picks, vec![0, 1, 0, 1]);
    }

    #[test]
    fn swrr_empty_available_is_none() {
        let mut swrr = Swrr::new(2);
        assert_eq!(swrr.pick(&[], &[1, 1]), None);
    }

    #[test]
    fn failover_order_primary_then_desc_weight() {
        // weights: idx0=1, idx1=3, idx2=2; available all; primary=0.
        let weights = [1u32, 3u32, 2u32];
        let avail = [0usize, 1usize, 2usize];
        let order = failover_order(0, &avail, &weights);
        // primary first, then descending weight: 1(w3), 2(w2).
        assert_eq!(order, vec![0, 1, 2]);
    }

    #[test]
    fn failover_order_ties_by_config_order() {
        // idx0,1,2 all weight 1; primary=1; ties keep config order (0 then 2).
        let weights = [1u32, 1u32, 1u32];
        let avail = [0usize, 1usize, 2usize];
        let order = failover_order(1, &avail, &weights);
        assert_eq!(order, vec![1, 0, 2]);
    }
}
