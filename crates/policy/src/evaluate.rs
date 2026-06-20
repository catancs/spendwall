use crate::counter::SpendWindowCounter;
use crate::types::Cap;
use spendwall_core::{crosses_approaching, Action, AgentId, CapId, PolicyDecision, ScopeAxes};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SpendRequest {
    pub agent_id: AgentId,
    pub provider: String,
    pub model: String,
    pub tags: HashMap<String, String>,
    pub estimated_cost_cents: i64,
    /// App label resolved from the calling process's peer-creds at UDS
    /// accept (see `spendwall_core::PeerInfo::app_label`). `None` when
    /// the request didn't arrive over UDS or peer-cred resolution failed.
    /// Threaded into `ScopeAxes::app` so per-app caps can match.
    pub app: Option<String>,
    /// The `id` of the virtual key that authenticated the request, if any.
    /// `None` for an anonymous/legacy bearer or non-key paths (e.g. the proxy).
    /// Threaded into `ScopeAxes::key_id` so per-key caps (VK3) can match and the
    /// audit row attributes spend to the key.
    pub key_id: Option<String>,
    /// The team this request's spend is attributed to (Tier 2). Resolved at the
    /// policy-check call site from the SAME source ingest uses, so a request and
    /// the spend_event it produces never disagree:
    /// * SDK/UDS path — the authenticating virtual key's `team_id`.
    /// * Proxy path — `agent_assignments[agent_id]` via the shared
    ///   `AgentTeamResolver` (the same resolver the audit writer uses at ingest).
    ///
    /// Used as an additional AND filter on cap matching (see `evaluate`): a
    /// team-scoped cap (`team_id = Some(t)`) binds ONLY when this equals
    /// `Some(t)`; a global cap (`team_id = None`) binds regardless. `None` here
    /// (unteamed request) matches only global caps. This is NOT a scope axis —
    /// it is a separate ownership filter that composes with `ScopePredicate`.
    pub team_id: Option<i64>,
}

impl SpendRequest {
    pub fn axes(&self) -> ScopeAxes {
        ScopeAxes {
            agent_id: self.agent_id.as_str().to_string(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            app: self.app.clone(),
            key_id: self.key_id.clone(),
            tags: self.tags.clone(),
        }
    }
}

/// Tier 2 team filter for cap matching (see `evaluate`). Returns whether a cap
/// with the given `cap_team` applies to a request resolved to `req_team`:
///
/// * `cap_team = None` (GLOBAL) → always `true`: a global cap binds to any
///   request, teamed or not (today's behavior, unchanged).
/// * `cap_team = Some(t)` → `true` iff `req_team == Some(t)`: a team-scoped cap
///   binds only to its own team's spend. A request in a different team, or an
///   unteamed request (`None`), is excluded.
///
/// Kept as a tiny pure function so the (money-path) semantics are exhaustively
/// unit-testable in isolation and can't drift from the comment.
fn cap_matches_team(cap_team: Option<i64>, req_team: Option<i64>) -> bool {
    match cap_team {
        None => true,
        Some(t) => req_team == Some(t),
    }
}

pub fn evaluate(
    req: &SpendRequest,
    caps: &[Cap],
    counters: &mut HashMap<CapId, SpendWindowCounter>,
) -> PolicyDecision {
    let scope = req.axes();
    // Tier 2 team-aware enforcement. A cap binds to this request iff BOTH:
    //   1. its `scope` predicate matches (unchanged behavior), AND
    //   2. it passes the team filter `cap_matches_team` below.
    //
    // Team filter (an additional AND on top of scope; never relaxes it):
    //   * `cap.team_id = None`  → GLOBAL: binds to any request (today's behavior).
    //   * `cap.team_id = Some(t)` → binds ONLY when `req.team_id == Some(t)`.
    //     A request resolved to a different team — or to no team (`None`) —
    //     does NOT match this cap (a team-scoped cap limits only its own team's
    //     spend; an unteamed request matches only global caps).
    // The request's `team_id` is resolved at the call site from the SAME source
    // ingest uses (key team on the SDK path; agent_assignments via the shared
    // `AgentTeamResolver` on the proxy path), so a request and the spend_event
    // it produces agree on team. Matched-cap limit evaluation below is unchanged.
    let matching: Vec<&Cap> =
        caps.iter().filter(|c| cap_matches_team(c.team_id, req.team_id) && c.scope.matches(&scope)).collect();

    // One wall-clock read for the whole evaluation so every matching cap resolves
    // its window against a consistent `now`. For rolling caps `window_len` returns
    // `period` exactly (behavior unchanged); for calendar caps it returns
    // `now - boundary`, which the Instant-based counter consumes identically.
    let now_utc = chrono::Utc::now();

    let mut decision = PolicyDecision::default();
    for cap in &matching {
        let counter = counters.entry(cap.id.clone()).or_default();
        let used = counter.sum_in_window(cap.window_len(now_utc));
        let projected = used + req.estimated_cost_cents;
        // Approaching fires once per cap whenever this request *first crosses*
        // the 80% line (regardless of action). Computed against the
        // pre-increment `used` so a single request that takes a cap from
        // 70% → 95% still counts as a first crossing for this cap.
        let approaches = crosses_approaching(used, req.estimated_cost_cents, cap.limit_cents);
        if projected > cap.limit_cents {
            match cap.action {
                Action::Block => {
                    let mut blocked = PolicyDecision::blocked(cap.id.clone(), projected, cap.limit_cents)
                        .with_alert(cap.id.clone());
                    if approaches {
                        blocked = blocked.with_approaching(cap.id.clone());
                    }
                    return blocked;
                }
                Action::Alert => decision = decision.with_alert(cap.id.clone()),
                Action::RequireApproval => {
                    decision = decision.with_approval_required(cap.id.clone()).with_alert(cap.id.clone())
                }
            }
        }
        if approaches {
            decision = decision.with_approaching(cap.id.clone());
        }
    }

    // Optimistic increment; reconciled post-flight by the audit reconciliation task.
    for cap in &matching {
        counters.entry(cap.id.clone()).or_default().push(req.estimated_cost_cents);
    }

    decision
}
