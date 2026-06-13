//! Background recompute + daily-spend seasonal-spike detection.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use spendwall_alerts::{Alert, AlertDispatcher, AlertKind, Severity};
use spendwall_panel::{PanelEvent, PanelEventSender};

use crate::baselines;
use crate::detector::AnomalyDetector;
use crate::ewma::Baseline;
use crate::{AnomalyKind, Detection};

/// Day-of-week index Mon=0..Sun=6 from a UTC timestamp.
fn dow(ts: DateTime<Utc>) -> usize {
    ts.weekday().num_days_from_monday() as usize
}

/// Start-of-day (UTC) for a timestamp.
fn day_start(ts: DateTime<Utc>) -> DateTime<Utc> {
    ts.with_hour(0).unwrap().with_minute(0).unwrap().with_second(0).unwrap().with_nanosecond(0).unwrap()
}

/// What the loop carries across ticks: a set of `(agent_id, day_rfc3339)` keys
/// already folded, so completed-day folds run at most once per process.
#[derive(Default)]
pub struct TickMemory {
    folded_days: HashSet<(String, String)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct TickReport {
    pub event_baselines_updated: usize,
    pub days_folded: usize,
    pub detections: usize,
}

/// Sum of successful actual spend (falling back to estimated) per agent in
/// `[start, end)`. Returns (agent_id, total_cents).
async fn agent_totals(
    pool: &SqlitePool,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT agent_id,
                COALESCE(SUM(COALESCE(actual_cost_cents, estimated_cost_cents)), 0) AS total
         FROM spend_events
         WHERE ts >= ? AND ts < ? AND outcome = 'success'
         GROUP BY agent_id",
    )
    .bind(start.to_rfc3339())
    .bind(end.to_rfc3339())
    .fetch_all(pool)
    .await
}

/// The persisted `updated_at` of an agent's `daily_spend` baseline for a weekday
/// bucket, parsed to UTC. The fold is the only writer of these rows, so this
/// timestamp records when that weekday bucket was last folded — it is the
/// restart-safe watermark the in-memory `TickMemory` cannot provide. `None` when
/// no row exists yet.
async fn persisted_daily_updated_at(
    pool: &SqlitePool,
    agent_id: &str,
    bucket: &str,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT updated_at FROM anomaly_baselines
         WHERE agent_id = ? AND kind = 'daily_spend' AND bucket = ?",
    )
    .bind(agent_id)
    .bind(bucket)
    .fetch_optional(pool)
    .await?;
    Ok(raw.and_then(|s| DateTime::parse_from_rfc3339(&s).ok().map(|d| d.with_timezone(&Utc))))
}

fn fire(alerts: &Arc<AlertDispatcher>, agent_id: &str, det: &Detection) {
    let payload = serde_json::json!({
        "agent_id": agent_id,
        "message": det.message,
        "kind": det.kind.as_str(),
        "z_score": det.z_score,
        "observed_cents": det.observed_cents,
    });
    let alert = Alert { ts: Utc::now(), kind: AlertKind::SpendAnomaly, severity: det.severity, payload };
    let alerts = alerts.clone();
    tokio::spawn(async move {
        alerts.dispatch(&alert).await;
    });
}

fn severity_word(s: Severity) -> &'static str {
    match s {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Critical => "critical",
    }
}

/// One tick. `now` injected for tests.
pub async fn run_tick(
    pool: &SqlitePool,
    detector: &AnomalyDetector,
    alerts: &Arc<AlertDispatcher>,
    events: &PanelEventSender,
    mem: &mut TickMemory,
    now: DateTime<Utc>,
) -> Result<TickReport, sqlx::Error> {
    let cfg = detector.cfg();
    if !cfg.enabled {
        return Ok(TickReport::default());
    }
    let mut report = TickReport::default();

    let today_start = day_start(now);
    let yesterday_start = today_start - ChronoDuration::days(1);

    // (1) Fold the just-completed day (yesterday) into daily_spend baselines, once.
    let y_key = yesterday_start.to_rfc3339();
    let y_dow = dow(yesterday_start);
    let y_bucket = y_dow.to_string();
    for (agent_id, total) in agent_totals(pool, yesterday_start, today_start).await? {
        let mem_key = (agent_id.clone(), y_key.clone());
        if mem.folded_days.contains(&mem_key) {
            continue;
        }
        // Restart-safe guard: if this weekday bucket was already folded earlier
        // today, its persisted `updated_at` is >= today's boundary. The in-memory
        // `folded_days` is empty after a restart, so without this check a same-day
        // restart would fold yesterday's total into the EWMA a second time,
        // double-counting it. Mark it folded in memory and skip.
        if let Some(updated_at) = persisted_daily_updated_at(pool, &agent_id, &y_bucket).await? {
            if updated_at >= today_start {
                mem.folded_days.insert(mem_key);
                continue;
            }
        }
        let mut b = detector.daily_baseline(&agent_id, y_dow);
        b.update(total as f64, cfg.ewma_alpha);
        detector.set_daily_baseline(&agent_id, y_dow, b);
        baselines::upsert(pool, &agent_id, AnomalyKind::DailySpend, &y_bucket, &b, now).await?;
        mem.folded_days.insert(mem_key);
        report.days_folded += 1;
    }

    // (2) Recompute event_cost baselines from the last 24h of successful events.
    let recompute_since = now - ChronoDuration::hours(24);
    let costs = sqlx::query_as::<_, (String, i64)>(
        "SELECT agent_id, COALESCE(actual_cost_cents, estimated_cost_cents) AS c
         FROM spend_events
         WHERE ts >= ? AND outcome = 'success' AND COALESCE(actual_cost_cents, estimated_cost_cents) IS NOT NULL
         ORDER BY ts ASC",
    )
    .bind(recompute_since.to_rfc3339())
    .fetch_all(pool)
    .await?;
    use std::collections::HashMap;
    let mut acc: HashMap<String, Baseline> = HashMap::new();
    for (agent_id, c) in costs {
        acc.entry(agent_id).or_default().update(c as f64, cfg.ewma_alpha);
    }
    for (agent_id, b) in acc {
        detector.set_event_baseline(&agent_id, b);
        baselines::upsert(pool, &agent_id, AnomalyKind::EventCost, "", &b, now).await?;
        report.event_baselines_updated += 1;
    }

    // (3) Intra-day "already-exceeded" daily-spend detection.
    let t_dow = dow(today_start);
    let now_ms = now.timestamp_millis();
    for (agent_id, so_far) in agent_totals(pool, today_start, now).await? {
        let b = detector.daily_baseline(&agent_id, t_dow);
        let Some(z) = b.flag_high(so_far as f64, cfg.sensitivity_k, cfg.min_observations) else {
            continue;
        };
        // A daily-spend spike is one *ongoing* condition for the rest of the day,
        // not a stream of discrete events — so rate-limit the whole report (row +
        // alert + broadcast) by the cooldown. Otherwise a runaway that stays over
        // its ceiling would write a near-duplicate detection row and push a panel
        // event on every tick. (Inline event-cost outliers in the proxy stay
        // per-request, since each is a genuinely distinct call.)
        if !detector.should_alert(&agent_id, AnomalyKind::DailySpend, now_ms) {
            continue;
        }
        let severity = if z >= 2.0 * cfg.sensitivity_k { Severity::Critical } else { Severity::Warning };
        let det = Detection {
            kind: AnomalyKind::DailySpend,
            severity,
            observed_cents: so_far,
            baseline_mean_cents: b.mean.round() as i64,
            z_score: z,
            message: format!(
                "agent spent {so_far}\u{a2} today, {z:.1}\u{3c3} above its typical {:.0}\u{a2} for this weekday",
                b.mean
            ),
        };
        let id = Uuid::now_v7().to_string();
        baselines::insert_detection(pool, &id, now, &agent_id, &det, None, Some(today_start)).await?;
        fire(alerts, &agent_id, &det);
        events.send(PanelEvent::AnomalyDetected {
            agent_id: agent_id.clone(),
            kind: det.kind.as_str().to_string(),
            severity: severity_word(det.severity).to_string(),
        });
        report.detections += 1;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detector::AnomalyCfg;

    async fn pool() -> (SqlitePool, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let pool = spendwall_audit::open_pool(&path).await.unwrap();
        spendwall_audit::run_migrations_helper(&pool).await.unwrap();
        (pool, dir)
    }

    fn cfg() -> AnomalyCfg {
        AnomalyCfg {
            enabled: true,
            ewma_alpha: 0.3,
            sensitivity_k: 3.0,
            min_observations: 5,
            alert_cooldown_ms: 3_600_000,
        }
    }

    async fn seed(pool: &SqlitePool, agent: &str, ts: DateTime<Utc>, cents: i64) {
        let id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO spend_events
                (id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
                 estimated_cost_cents, actual_cost_cents, decision, binding_caps, tags,
                 request_id, upstream_status, duration_ms, outcome, schema_version)
             VALUES (?, ?, ?, 'anthropic', 'm', 'proxy', 1, 1, ?, ?, 'allowed', '[]', '{}',
                     NULL, 200, 5, 'success', 1)",
        )
        .bind(id)
        .bind(ts.to_rfc3339())
        .bind(agent)
        .bind(cents)
        .bind(cents)
        .execute(pool)
        .await
        .unwrap();
    }

    // A dispatcher with zero transports — dispatch is a no-op but exercises the path.
    fn test_dispatcher(pool: &SqlitePool) -> AlertDispatcher {
        AlertDispatcher::new(vec![], pool.clone(), Default::default())
    }

    #[tokio::test]
    async fn intra_day_runaway_is_detected() {
        let (pool, _dir) = pool().await;
        let det = AnomalyDetector::new(cfg());
        let alerts = Arc::new(test_dispatcher(&pool));
        let events = PanelEventSender::new();
        let mut mem = TickMemory::default();

        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z").unwrap().with_timezone(&Utc); // a Monday
                                                                                                     // Prime the daily baseline with REAL variance (a constant series has std 0
                                                                                                     // and the detector never flags it — that's the zero-variance guard).
        let mut b = Baseline::default();
        for &day_total in &[90.0, 110.0, 95.0, 105.0, 100.0, 108.0, 92.0, 102.0] {
            b.update(day_total, 0.3);
        }
        det.set_daily_baseline("agent-a", dow(day_start(now)), b);

        // Today the agent has already spent 5000¢ — a runaway.
        seed(&pool, "agent-a", day_start(now) + ChronoDuration::hours(2), 5000).await;

        let report = run_tick(&pool, &det, &alerts, &events, &mut mem, now).await.unwrap();
        assert_eq!(report.detections, 1, "the 5000¢ partial day should exceed the ~100¢ baseline ceiling");

        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM anomaly_detections WHERE kind='daily_spend'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn normal_day_no_detection() {
        let (pool, _dir) = pool().await;
        let det = AnomalyDetector::new(cfg());
        let alerts = Arc::new(test_dispatcher(&pool));
        let events = PanelEventSender::new();
        let mut mem = TickMemory::default();
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z").unwrap().with_timezone(&Utc);
        let mut b = Baseline::default();
        for &day_total in &[90.0, 110.0, 95.0, 105.0, 100.0, 108.0, 92.0, 102.0] {
            b.update(day_total, 0.3);
        }
        det.set_daily_baseline("agent-a", dow(day_start(now)), b);
        seed(&pool, "agent-a", day_start(now) + ChronoDuration::hours(2), 98).await;
        let report = run_tick(&pool, &det, &alerts, &events, &mut mem, now).await.unwrap();
        assert_eq!(report.detections, 0);
    }

    #[tokio::test]
    async fn sustained_runaway_is_rate_limited_within_cooldown() {
        // A daily-spend spike that persists across ticks must yield ONE detection
        // (row + alert + broadcast) per cooldown window, not one per tick.
        let (pool, _dir) = pool().await;
        let det = AnomalyDetector::new(cfg());
        let alerts = Arc::new(test_dispatcher(&pool));
        let events = PanelEventSender::new();
        let mut mem = TickMemory::default();
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z").unwrap().with_timezone(&Utc);
        let mut b = Baseline::default();
        for &day_total in &[90.0, 110.0, 95.0, 105.0, 100.0, 108.0, 92.0, 102.0] {
            b.update(day_total, 0.3);
        }
        det.set_daily_baseline("agent-a", dow(day_start(now)), b);
        seed(&pool, "agent-a", day_start(now) + ChronoDuration::hours(2), 5000).await;

        // First tick detects the runaway.
        let r1 = run_tick(&pool, &det, &alerts, &events, &mut mem, now).await.unwrap();
        assert_eq!(r1.detections, 1);
        // Second tick 5 minutes later — still inside the 1h cooldown → suppressed.
        let later = now + ChronoDuration::minutes(5);
        let r2 = run_tick(&pool, &det, &alerts, &events, &mut mem, later).await.unwrap();
        assert_eq!(r2.detections, 0, "sustained runaway must be rate-limited within the cooldown");

        // Only one detection row persisted despite two ticks over the ceiling.
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM anomaly_detections WHERE kind='daily_spend'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1, "only one detection row despite two over-ceiling ticks");
    }

    #[tokio::test]
    async fn completed_day_fold_is_idempotent_across_restart() {
        // A daemon restart on the same UTC day must not re-fold yesterday into
        // the seasonal EWMA (the in-memory watermark is gone, but the persisted
        // `updated_at` guards it).
        let (pool, _dir) = pool().await;
        let now = DateTime::parse_from_rfc3339("2026-06-15T08:00:00Z").unwrap().with_timezone(&Utc); // Monday
        let yesterday = day_start(now) - ChronoDuration::days(1); // Sunday 00:00
        seed(&pool, "agent-a", yesterday + ChronoDuration::hours(10), 200).await;

        // First daemon run: fold yesterday once.
        let det1 = AnomalyDetector::new(cfg());
        let alerts = Arc::new(test_dispatcher(&pool));
        let events = PanelEventSender::new();
        let mut mem1 = TickMemory::default();
        let r1 = run_tick(&pool, &det1, &alerts, &events, &mut mem1, now).await.unwrap();
        assert_eq!(r1.days_folded, 1);

        // Simulate a restart: a brand-new detector seeded from persisted baselines,
        // with a fresh (empty) TickMemory. Re-run the tick later the same day.
        let det2 = AnomalyDetector::new(cfg());
        for row in baselines::load_all(&pool).await.unwrap() {
            match (row.kind.as_str(), row.bucket.parse::<usize>()) {
                ("daily_spend", Ok(d)) => det2.set_daily_baseline(&row.agent_id, d, row.baseline),
                _ => det2.set_event_baseline(&row.agent_id, row.baseline),
            }
        }
        let mut mem2 = TickMemory::default();
        let later = now + ChronoDuration::hours(2);
        let r2 = run_tick(&pool, &det2, &alerts, &events, &mut mem2, later).await.unwrap();
        assert_eq!(r2.days_folded, 0, "yesterday must not be folded twice across a restart");

        // The persisted baseline reflects exactly one fold (sample_count == 1),
        // not two — proof the daily total wasn't double-counted.
        let count: i64 = sqlx::query_scalar(
            "SELECT sample_count FROM anomaly_baselines WHERE agent_id='agent-a' AND kind='daily_spend'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1, "yesterday folded exactly once despite the restart");
    }
}
