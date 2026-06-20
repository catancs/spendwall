use crate::AuditPool;
use chrono::{DateTime, Utc};
use serde::Serialize;

/// The team-visibility filter applied to EVERY analytics read (Tier 2 §6.2).
///
/// This is the ONE place team-scoping is expressed; [`TeamScope::and_clause`]
/// produces the SQL fragment threaded into every query in this module (and the
/// CSV export + WS stream upstream), so there is exactly one place to audit for
/// a confidentiality leak. The panel builds it from `ResolvedSessionUser` via
/// the `spend_scope` helper.
///
/// Semantics (design §6.2):
/// - `Admin` — no filter: all rows including `team_id IS NULL` (unassigned).
/// - `Teams(ids)` — `team_id IN (ids)`; an EMPTY id set matches NO rows (a
///   non-admin with no team membership sees nothing — fail closed). NULL-team
///   (unassigned) rows are NEVER visible to a non-admin.
///
/// The ids are `i64` from the DB, never user strings, so inlining them into the
/// SQL fragment is injection-safe (sqlx cannot positionally bind a variadic
/// `IN` list, and column/identifier-style interpolation of trusted integers is
/// the same pattern `percentiles_for_column` already uses for a fixed column).
#[derive(Debug, Clone)]
pub enum TeamScope {
    /// Sees everything, including unassigned (NULL-team) rows.
    Admin,
    /// Sees only rows whose `team_id` is in this set. Empty ⇒ no rows.
    Teams(Vec<i64>),
}

impl TeamScope {
    /// Convenience constructor for the admin (unfiltered) scope.
    pub fn admin() -> Self {
        TeamScope::Admin
    }

    /// An SQL fragment beginning with `" AND ..."` (or empty for `Admin`),
    /// safe to concatenate after an existing `WHERE`. Every query in this
    /// module appends this immediately after its `WHERE ts >= ?` (or other
    /// leading predicate). Integers are inlined; no bind params are consumed,
    /// so it composes with the existing positional binds without reordering.
    pub fn and_clause(&self) -> String {
        match self {
            TeamScope::Admin => String::new(),
            TeamScope::Teams(ids) if ids.is_empty() => {
                // No memberships → match no rows. `team_id IN ()` is a SQL
                // syntax error, so use an always-false predicate instead.
                " AND 0 = 1".to_string()
            }
            TeamScope::Teams(ids) => {
                let list =
                    ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
                // NULL-team rows are excluded for non-admins (IN never matches NULL).
                format!(" AND team_id IN ({list})")
            }
        }
    }
}

#[derive(Clone)]
pub struct AuditQuery {
    pool: AuditPool,
}

#[derive(Debug, Serialize)]
pub struct PerAgentRow {
    pub agent_id: String,
    pub cost_cents: i64,
}

/// One bucket of `spendwall ls --by app`: human label + summed actual cost.
/// Anonymous rows (NULL `peer_app`, e.g. proxy or webhook traffic) are
/// rolled up into a single bucket labelled `"(anonymous)"` so the total
/// reconciles against `period_total`.
#[derive(Debug, Serialize)]
pub struct PerAppRow {
    pub app: String,
    pub cost_cents: i64,
}

/// One hourly bucket of the spend-over-time chart: RFC3339 hour start (UTC,
/// `…THH:00:00Z`) + summed actual cost of successful spends in that hour.
#[derive(Debug, Serialize)]
pub struct SeriesPoint {
    pub bucket: String,
    pub cost_cents: i64,
}

/// One bucket of the per-model spend breakdown: model label + summed actual
/// cost of successful spends. Rows with a NULL `model` (events that never
/// resolved a model — e.g. reconciliation/webhook traffic) roll up into a
/// single `"(unknown)"` bucket so the slice reconciles against `period_total`.
#[derive(Debug, Serialize)]
pub struct PerModelRow {
    pub model: String,
    pub cost_cents: i64,
}

/// One bucket of the per-provider spend breakdown: provider label + summed
/// actual cost of successful spends. `provider` is NOT NULL in the schema, so
/// there is no catch-all bucket here.
#[derive(Debug, Serialize)]
pub struct PerProviderRow {
    pub provider: String,
    pub cost_cents: i64,
}

/// One bucket of the per-key spend breakdown: virtual-key id + summed actual
/// cost of successful spends.
///
/// ATTRIBUTION NOTE: `spend_events` has NO `key_id` column (the virtual-key id
/// is only a scope axis on `ScopePredicate`/`ScopeAxes`; the audit writer never
/// persists it as its own column). The only place a key id can surface in the
/// audit row is the `tags` JSON, so this groups on `json_extract(tags,
/// '$.key_id')`. Rows where that tag is absent — i.e. all current traffic,
/// since nothing writes the tag yet — fold into a single `"(unattributed)"`
/// bucket. Wiring the proxy/SDK to stamp `tags.key_id` (out of this layer's
/// scope) would light this breakdown up without any query change.
#[derive(Debug, Serialize)]
pub struct PerKeyRow {
    pub key_id: String,
    pub cost_cents: i64,
}

/// Success/error analytics over a window: total request count, the count
/// considered successful (`outcome = 'success'`), the count blocked by a cap
/// (`decision = 'blocked'`), and a per-`outcome` breakdown of every non-success
/// outcome (the "top failure reasons"), descending by count.
///
/// Content-free: every field is a count or an enum label — no costs, no tags,
/// no request bodies.
#[derive(Debug, Serialize)]
pub struct OutcomeStats {
    pub total: i64,
    pub success: i64,
    pub blocked: i64,
    pub failures: Vec<OutcomeCount>,
}

/// One `(outcome, count)` pair for the failure-reason breakdown.
#[derive(Debug, Serialize)]
pub struct OutcomeCount {
    pub outcome: String,
    pub count: i64,
}

/// Latency percentiles over a time window, content-free. `total_*` are computed
/// over `duration_ms` (the full request latency, present on most rows);
/// `ttft_*` over `ttft_ms` (time-to-first-token, only the SSE streaming path
/// populates it). Each percentile is `None` when no row in the window has a
/// non-NULL value for that column (`count == 0`). `total_count` / `ttft_count`
/// are the sample sizes the percentiles were drawn from, so the UI can show
/// "n=…" and suppress noisy percentiles on tiny samples.
#[derive(Debug, Serialize, PartialEq)]
pub struct LatencyPercentiles {
    pub total_count: i64,
    pub total_p50_ms: Option<i64>,
    pub total_p90_ms: Option<i64>,
    pub total_p99_ms: Option<i64>,
    pub ttft_count: i64,
    pub ttft_p50_ms: Option<i64>,
    pub ttft_p90_ms: Option<i64>,
    pub ttft_p99_ms: Option<i64>,
}

/// One CSV-export row of `spend_events` — the metadata-only column projection
/// streamed by the panel's `/api/spend/export.csv` route. Content-free: no
/// tags, no request bodies, only the per-request envelope.
#[derive(Debug, sqlx::FromRow)]
pub struct ExportRow {
    pub ts: String,
    pub agent_id: String,
    pub provider: String,
    pub model: Option<String>,
    pub decision: String,
    pub outcome: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub estimated_cost_cents: i64,
    pub actual_cost_cents: Option<i64>,
}

impl AuditQuery {
    pub fn new(pool: AuditPool) -> Self {
        Self { pool }
    }

    /// Borrow the underlying SQLite pool. Used by Phase-4 approval helpers
    /// (panel routes, expirer, proxy hold-and-poll) that share the audit DB
    /// without owning a copy of the pool handle.
    pub fn pool(&self) -> &AuditPool {
        &self.pool
    }

    pub async fn period_total(
        &self,
        since: DateTime<Utc>,
        scope: &TeamScope,
    ) -> Result<i64, sqlx::Error> {
        let v: Option<i64> = sqlx::query_scalar(&format!(
            "SELECT COALESCE(SUM(actual_cost_cents),0) FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .fetch_one(&self.pool)
        .await?;
        Ok(v.unwrap_or(0))
    }

    pub async fn per_agent(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<PerAgentRow>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(&format!(
            "SELECT agent_id, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}
             GROUP BY agent_id ORDER BY c DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(a, c)| PerAgentRow { agent_id: a, cost_cents: c }).collect())
    }

    /// Group successful spend by resolved `peer_app` label. Rows with NULL
    /// `peer_app` (anonymous: capture failed or arrived via non-UDS path)
    /// are rolled into a single `"(anonymous)"` bucket; that bucket is
    /// always the catch-all so the per-app slice sums to `period_total`.
    pub async fn per_app(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<PerAppRow>, sqlx::Error> {
        let rows: Vec<(Option<String>, i64)> = sqlx::query_as(&format!(
            "SELECT peer_app, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}
             GROUP BY peer_app ORDER BY c DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(label, c)| PerAppRow {
                app: label.unwrap_or_else(|| "(anonymous)".to_string()),
                cost_cents: c,
            })
            .collect())
    }

    /// Successful spend grouped into hourly buckets since `since`, ascending.
    /// Buckets with no spend are simply absent (the UI renders gaps as zero).
    pub async fn period_series(
        &self,
        since: DateTime<Utc>,
        scope: &TeamScope,
    ) -> Result<Vec<SeriesPoint>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(&format!(
            "SELECT strftime('%Y-%m-%dT%H:00:00Z', ts) AS bucket,
                    COALESCE(SUM(actual_cost_cents),0) AS c
             FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}
             GROUP BY bucket ORDER BY bucket ASC",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(bucket, c)| SeriesPoint { bucket, cost_cents: c }).collect())
    }

    /// Group successful spend by `model`, top `limit` descending. Rows with a
    /// NULL `model` roll into a single `"(unknown)"` bucket (mirrors `per_app`'s
    /// `"(anonymous)"` catch-all) so the slice sums to `period_total`.
    pub async fn per_model(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<PerModelRow>, sqlx::Error> {
        let rows: Vec<(Option<String>, i64)> = sqlx::query_as(&format!(
            "SELECT model, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}
             GROUP BY model ORDER BY c DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(label, c)| PerModelRow {
                model: label.unwrap_or_else(|| "(unknown)".to_string()),
                cost_cents: c,
            })
            .collect())
    }

    /// Group successful spend by `provider`, top `limit` descending. `provider`
    /// is NOT NULL, so there is no catch-all bucket.
    pub async fn per_provider(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<PerProviderRow>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(&format!(
            "SELECT provider, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}
             GROUP BY provider ORDER BY c DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(provider, c)| PerProviderRow { provider, cost_cents: c }).collect())
    }

    /// Group successful spend by virtual-key id, top `limit` descending. See
    /// [`PerKeyRow`]: there is no `key_id` column, so this reads the id from
    /// `tags.key_id`; rows without that tag fold into `"(unattributed)"`.
    pub async fn per_key(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<PerKeyRow>, sqlx::Error> {
        let rows: Vec<(Option<String>, i64)> = sqlx::query_as(&format!(
            "SELECT json_extract(tags, '$.key_id') AS k,
                    COALESCE(SUM(actual_cost_cents),0) AS c
             FROM spend_events
             WHERE ts >= ? AND outcome = 'success'{}
             GROUP BY k ORDER BY c DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(label, c)| PerKeyRow {
                key_id: label.unwrap_or_else(|| "(unattributed)".to_string()),
                cost_cents: c,
            })
            .collect())
    }

    /// Success/error analytics over the window: total request count, success
    /// count, blocked count, and a descending per-`outcome` breakdown of every
    /// non-success outcome (the "top failure reasons"). Unlike the spend
    /// breakdowns this counts EVERY event in the window regardless of outcome
    /// (so the error rate has the full denominator). Content-free.
    pub async fn outcome_stats(
        &self,
        since: DateTime<Utc>,
        scope: &TeamScope,
    ) -> Result<OutcomeStats, sqlx::Error> {
        let since = since.to_rfc3339();
        let sc = scope.and_clause();
        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM spend_events WHERE ts >= ?{sc}"))
                .bind(&since)
                .fetch_one(&self.pool)
                .await?;
        let success: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM spend_events WHERE ts >= ? AND outcome = 'success'{sc}"
        ))
        .bind(&since)
        .fetch_one(&self.pool)
        .await?;
        let blocked: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM spend_events WHERE ts >= ? AND decision = 'blocked'{sc}"
        ))
        .bind(&since)
        .fetch_one(&self.pool)
        .await?;
        let failures: Vec<(String, i64)> = sqlx::query_as(&format!(
            "SELECT outcome, COUNT(*) AS c FROM spend_events
             WHERE ts >= ? AND outcome != 'success'{sc}
             GROUP BY outcome ORDER BY c DESC",
        ))
        .bind(&since)
        .fetch_all(&self.pool)
        .await?;
        Ok(OutcomeStats {
            total,
            success,
            blocked,
            failures: failures.into_iter().map(|(outcome, count)| OutcomeCount { outcome, count }).collect(),
        })
    }

    /// Latency percentiles (p50/p90/p99) over `duration_ms` (total request
    /// latency) and `ttft_ms` (time-to-first-token) for the window since
    /// `since`. Content-free: every output is a count or a millisecond number.
    ///
    /// APPROACH (SQLite has no native percentile fn): for each column we
    /// count the non-NULL rows in the window (`n`), then for each percentile
    /// `p` fetch the single value at the nearest-rank index
    /// `floor(p * (n - 1))` from the ascending-ordered list via
    /// `ORDER BY col ASC LIMIT 1 OFFSET ?`. This is O(n log n) per fetch on the
    /// `ts` index range; with the per-1h-window UI cadence the row counts are
    /// small. NULL columns (e.g. `ttft_ms` for non-streaming/buffered rows) are
    /// excluded by the `IS NOT NULL` predicate, so they never skew the sample —
    /// a window with zero streaming rows yields `ttft_* = None` honestly.
    pub async fn latency_percentiles(
        &self,
        since: DateTime<Utc>,
        scope: &TeamScope,
    ) -> Result<LatencyPercentiles, sqlx::Error> {
        let since = since.to_rfc3339();
        let sc = scope.and_clause();
        let (total_count, total_p50, total_p90, total_p99) =
            self.percentiles_for_column("duration_ms", &since, &sc).await?;
        let (ttft_count, ttft_p50, ttft_p90, ttft_p99) =
            self.percentiles_for_column("ttft_ms", &since, &sc).await?;
        Ok(LatencyPercentiles {
            total_count,
            total_p50_ms: total_p50,
            total_p90_ms: total_p90,
            total_p99_ms: total_p99,
            ttft_count,
            ttft_p50_ms: ttft_p50,
            ttft_p90_ms: ttft_p90,
            ttft_p99_ms: ttft_p99,
        })
    }

    /// Returns `(count, p50, p90, p99)` for one INTEGER column over the window.
    /// `col` is a fixed internal identifier (`"duration_ms"` | `"ttft_ms"`) —
    /// never user input — so interpolating it into the SQL is safe (sqlx can't
    /// bind a column name). Each percentile is `None` when `count == 0`.
    async fn percentiles_for_column(
        &self,
        col: &str,
        since: &str,
        scope_clause: &str,
    ) -> Result<(i64, Option<i64>, Option<i64>, Option<i64>), sqlx::Error> {
        let count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM spend_events WHERE ts >= ? AND {col} IS NOT NULL{scope_clause}"
        ))
        .bind(since)
        .fetch_one(&self.pool)
        .await?;
        if count == 0 {
            return Ok((0, None, None, None));
        }
        let p50 = self.percentile_at(col, since, count, 0.50, scope_clause).await?;
        let p90 = self.percentile_at(col, since, count, 0.90, scope_clause).await?;
        let p99 = self.percentile_at(col, since, count, 0.99, scope_clause).await?;
        Ok((count, p50, p90, p99))
    }

    /// Fetch the nearest-rank percentile value for `col`: the value at index
    /// `floor(p * (n - 1))` in the ascending-sorted, non-NULL list of length
    /// `n`. `col` is a fixed internal identifier (see `percentiles_for_column`).
    async fn percentile_at(
        &self,
        col: &str,
        since: &str,
        n: i64,
        p: f64,
        scope_clause: &str,
    ) -> Result<Option<i64>, sqlx::Error> {
        // floor(p * (n-1)), clamped to [0, n-1]. n >= 1 here (caller guards 0).
        let idx = ((p * (n - 1) as f64).floor() as i64).clamp(0, n - 1);
        let v: Option<i64> = sqlx::query_scalar(&format!(
            "SELECT {col} FROM spend_events WHERE ts >= ? AND {col} IS NOT NULL{scope_clause}
             ORDER BY {col} ASC LIMIT 1 OFFSET ?"
        ))
        .bind(since)
        .bind(idx)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(v)
    }

    /// Metadata-only rows of `spend_events` in the window, newest first, for the
    /// CSV export. Caps at `limit` rows. Content-free projection (see
    /// [`ExportRow`]).
    pub async fn export_rows(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<ExportRow>, sqlx::Error> {
        sqlx::query_as::<_, ExportRow>(&format!(
            "SELECT ts, agent_id, provider, model, decision, outcome,
                    input_tokens, output_tokens, estimated_cost_cents, actual_cost_cents
             FROM spend_events WHERE ts >= ?{} ORDER BY ts DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }
}

/// One row from `anomaly_detections`, newest first.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct DetectionRow {
    pub id: String,
    pub ts: String,
    pub agent_id: String,
    pub kind: String,
    pub severity: String,
    pub observed_cents: i64,
    pub baseline_mean_cents: i64,
    pub z_score: f64,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct EventRow {
    pub id: String,
    pub ts: String,
    pub agent_id: String,
    pub provider: String,
    pub decision: String,
    pub estimated_cost_cents: i64,
    pub actual_cost_cents: Option<i64>,
    pub outcome: String,
}

// Decoder shape for `SELECT id, ts, agent_id, provider, decision,
// estimated_cost_cents, actual_cost_cents, outcome ...` — used twice
// (recent_non_allowed, tag_filter). Aliased to satisfy clippy's
// `type_complexity` lint and to give the column projection a name.
type EventRowTuple = (String, String, String, String, String, i64, Option<i64>, String);

/// Column projection shared by every event query (`recent_non_allowed`,
/// `tag_filter`, `events_filtered`).
const EVENT_COLS: &str =
    "id, ts, agent_id, provider, decision, estimated_cost_cents, actual_cost_cents, outcome";

fn event_from_tuple(t: EventRowTuple) -> EventRow {
    let (id, ts, agent_id, provider, decision, estimated_cost_cents, actual_cost_cents, outcome) = t;
    EventRow { id, ts, agent_id, provider, decision, estimated_cost_cents, actual_cost_cents, outcome }
}

impl AuditQuery {
    pub async fn recent_non_allowed(
        &self,
        since: DateTime<Utc>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<EventRow>, sqlx::Error> {
        let rows: Vec<EventRowTuple> = sqlx::query_as(&format!(
            "SELECT {EVENT_COLS} FROM spend_events WHERE decision != 'allowed' AND ts >= ?{}
             ORDER BY ts DESC LIMIT ?",
            scope.and_clause()
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(event_from_tuple).collect())
    }

    /// Per-request events matching any combination of agent / app / tag, within
    /// the time window, newest first. Filters that are `None` are not applied —
    /// no filter means "all events since". Powers the panel's usage drill-down.
    #[allow(clippy::too_many_arguments)] // since + 4 optional filters + limit + scope
    pub async fn events_filtered(
        &self,
        since: DateTime<Utc>,
        agent: Option<&str>,
        app: Option<&str>,
        tag_key: Option<&str>,
        tag_value: Option<&str>,
        limit: i64,
        scope: &TeamScope,
    ) -> Result<Vec<EventRow>, sqlx::Error> {
        // Team scope appended first (no bind params) so the later optional
        // agent/app/tag binds keep their positional order.
        let mut sql =
            format!("SELECT {EVENT_COLS} FROM spend_events WHERE ts >= ?{}", scope.and_clause());
        if agent.is_some() {
            sql.push_str(" AND agent_id = ?");
        }
        if app.is_some() {
            sql.push_str(" AND peer_app = ?");
        }
        let tag = tag_key.zip(tag_value);
        if tag.is_some() {
            sql.push_str(" AND json_extract(tags, ?) = ?");
        }
        sql.push_str(" ORDER BY ts DESC LIMIT ?");

        let mut q = sqlx::query_as::<_, EventRowTuple>(&sql).bind(since.to_rfc3339());
        if let Some(a) = agent {
            q = q.bind(a.to_string());
        }
        if let Some(a) = app {
            q = q.bind(a.to_string());
        }
        if let Some((k, v)) = tag {
            q = q.bind(format!("$.{k}")).bind(v.to_string());
        }
        let rows = q.bind(limit).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(event_from_tuple).collect())
    }

    /// Recent anomaly detections, newest first. Read-only feed for the panel
    /// `/api/anomalies` route; `request_id`/`window_start` are intentionally
    /// omitted since the UI list only renders the summary columns.
    pub async fn list_recent_detections(&self, limit: i64) -> Result<Vec<DetectionRow>, sqlx::Error> {
        sqlx::query_as::<_, DetectionRow>(
            "SELECT id, ts, agent_id, kind, severity, observed_cents,
                    baseline_mean_cents, z_score, message
             FROM anomaly_detections ORDER BY ts DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn tag_filter(
        &self,
        key: &str,
        value: &str,
        since: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<EventRow>, sqlx::Error> {
        let path = format!("$.{key}");
        let rows: Vec<EventRowTuple> = sqlx::query_as(&format!(
            "SELECT {EVENT_COLS} FROM spend_events WHERE json_extract(tags, ?) = ? AND ts >= ?
             ORDER BY ts DESC LIMIT ?",
        ))
        .bind(&path)
        .bind(value)
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(event_from_tuple).collect())
    }
}
