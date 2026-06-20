use crate::migrations::run_migrations;
use crate::writer_tests as wt; // re-use sample_event helper
use crate::{open_pool, AuditQuery, AuditWriter};
use chrono::{Duration, Utc};
use tempfile::tempdir;

#[tokio::test]
async fn period_total_sums_actual_cost_for_success() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    h.send(wt::sample_event("a1", 50));
    h.send(wt::sample_event("a1", 25));
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool.clone());
    let since = Utc::now() - Duration::hours(1);
    let total = q.period_total(since, &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(total, 75);
}

#[tokio::test]
async fn per_agent_breakdown_returns_top_n_descending() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    h.send(wt::sample_event("small", 10));
    h.send(wt::sample_event("big", 500));
    h.send(wt::sample_event("big", 200));
    h.send(wt::sample_event("mid", 50));
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_agent(Utc::now() - Duration::hours(1), 10, &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(rows[0].agent_id, "big");
    assert_eq!(rows[0].cost_cents, 700);
    assert_eq!(rows[1].agent_id, "mid");
    assert_eq!(rows[2].agent_id, "small");
}

#[tokio::test]
async fn recent_non_allowed_returns_blocked_only() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let mut blocked = wt::sample_event("a", 10);
    blocked.decision_str = "blocked".into();
    blocked.outcome = spendwall_core::Outcome::CapBlocked;
    h.send(blocked);
    h.send(wt::sample_event("a", 5)); // allowed
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q
        .recent_non_allowed(chrono::Utc::now() - Duration::hours(1), 100, &crate::TeamScope::admin())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].decision, "blocked");
}

#[tokio::test]
async fn list_recent_detections_newest_first() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();

    let t1 = "2026-06-13T10:00:00Z";
    let t2 = "2026-06-13T11:00:00Z";
    for (id, ts) in [("d1", t1), ("d2", t2)] {
        sqlx::query(
            "INSERT INTO anomaly_detections
                (id, ts, agent_id, kind, severity, observed_cents,
                 baseline_mean_cents, z_score, message)
             VALUES (?, ?, 'a1', 'event_cost', 'warning', 500, 100, 4.2, 'spike')",
        )
        .bind(id)
        .bind(ts)
        .execute(&pool)
        .await
        .unwrap();
    }

    let q = AuditQuery::new(pool);
    let rows = q.list_recent_detections(10).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].ts, t2); // newest first
    assert_eq!(rows[1].ts, t1);
}

#[tokio::test]
async fn period_series_buckets_by_hour() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();

    // Two successful events one hour apart, plus a second in the later hour.
    // Use the writer helper (real column shape) and override only the timestamp.
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    for (ts, cents) in
        [("2026-06-17T10:15:00Z", 100i64), ("2026-06-17T11:05:00Z", 30), ("2026-06-17T11:45:00Z", 70)]
    {
        let mut e = wt::sample_event("a1", cents);
        e.spend.ts = ts.parse().unwrap();
        h.send(e);
    }
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let pts = q.period_series(Utc::now() - Duration::days(3650), &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(pts.len(), 2, "two distinct hour buckets");
    assert_eq!(pts[0].bucket, "2026-06-17T10:00:00Z"); // ascending
    assert_eq!(pts[0].cost_cents, 100);
    assert_eq!(pts[1].bucket, "2026-06-17T11:00:00Z");
    assert_eq!(pts[1].cost_cents, 100); // 30 + 70
}

#[tokio::test]
async fn per_app_breakdown_groups_by_label() {
    use spendwall_core::PeerInfo;
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    let mut claude = wt::sample_event("a", 100);
    claude.peer = Some(PeerInfo { pid: 1, uid: 501, exe_path: None, app_label: Some("claude-code".into()) });
    h.send(claude);
    let mut cursor = wt::sample_event("a", 40);
    cursor.peer = Some(PeerInfo { pid: 2, uid: 501, exe_path: None, app_label: Some("cursor".into()) });
    h.send(cursor);
    h.send(wt::sample_event("a", 7)); // peer: None -> "(anonymous)"
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_app(Utc::now() - Duration::hours(1), 10, &crate::TeamScope::admin()).await.unwrap();
    let by: std::collections::HashMap<_, _> = rows.iter().map(|r| (r.app.as_str(), r.cost_cents)).collect();
    assert_eq!(by.get("claude-code"), Some(&100));
    assert_eq!(by.get("cursor"), Some(&40));
    assert_eq!(by.get("(anonymous)"), Some(&7));
}

#[tokio::test]
async fn tag_filter_finds_matching_customer() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let mut acme = wt::sample_event("a", 10);
    acme.spend.tags.insert("customer_id".into(), "acme".into());
    h.send(acme);
    let mut other = wt::sample_event("a", 10);
    other.spend.tags.insert("customer_id".into(), "other".into());
    h.send(other);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows =
        q.tag_filter("customer_id", "acme", chrono::Utc::now() - Duration::hours(1), 100).await.unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn per_model_breakdown_groups_by_model_descending() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    let mut gpt4 = wt::sample_event("a", 100);
    gpt4.spend.model = Some("gpt-4".into());
    h.send(gpt4);
    let mut gpt4b = wt::sample_event("a", 200);
    gpt4b.spend.model = Some("gpt-4".into());
    h.send(gpt4b);
    let mut opus = wt::sample_event("a", 50);
    opus.spend.model = Some("claude-opus".into());
    h.send(opus);
    let mut unknown = wt::sample_event("a", 7);
    unknown.spend.model = None; // -> "(unknown)"
    h.send(unknown);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_model(Utc::now() - Duration::hours(1), 10, &crate::TeamScope::admin()).await.unwrap();
    let by: std::collections::HashMap<_, _> = rows.iter().map(|r| (r.model.as_str(), r.cost_cents)).collect();
    assert_eq!(by.get("gpt-4"), Some(&300));
    assert_eq!(by.get("claude-opus"), Some(&50));
    assert_eq!(by.get("(unknown)"), Some(&7));
    // Descending: gpt-4 (300) is first.
    assert_eq!(rows[0].model, "gpt-4");
    assert_eq!(rows[0].cost_cents, 300);
}

#[tokio::test]
async fn per_provider_breakdown_groups_by_provider() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    let mut openai = wt::sample_event("a", 100);
    openai.spend.provider = "openai".into();
    h.send(openai);
    let mut anthropic = wt::sample_event("a", 250);
    anthropic.spend.provider = "anthropic".into();
    h.send(anthropic);
    let mut anthropic2 = wt::sample_event("a", 50);
    anthropic2.spend.provider = "anthropic".into();
    h.send(anthropic2);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_provider(Utc::now() - Duration::hours(1), 10, &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(rows[0].provider, "anthropic");
    assert_eq!(rows[0].cost_cents, 300);
    assert_eq!(rows[1].provider, "openai");
    assert_eq!(rows[1].cost_cents, 100);
    // The per-provider slice sums to period_total (all successful spend).
    let total: i64 = rows.iter().map(|r| r.cost_cents).sum();
    assert_eq!(total, 400);
}

#[tokio::test]
async fn per_key_breakdown_uses_tags_key_id_with_unattributed_fallback() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    // Two events tagged with a key_id, plus one with no tag (-> "(unattributed)").
    let mut ci = wt::sample_event("a", 100);
    ci.spend.tags.insert("key_id".into(), "ci-bot".into());
    h.send(ci);
    let mut ci2 = wt::sample_event("a", 40);
    ci2.spend.tags.insert("key_id".into(), "ci-bot".into());
    h.send(ci2);
    h.send(wt::sample_event("a", 9)); // no key_id tag
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_key(Utc::now() - Duration::hours(1), 10, &crate::TeamScope::admin()).await.unwrap();
    let by: std::collections::HashMap<_, _> =
        rows.iter().map(|r| (r.key_id.as_str(), r.cost_cents)).collect();
    assert_eq!(by.get("ci-bot"), Some(&140));
    assert_eq!(by.get("(unattributed)"), Some(&9));
}

#[tokio::test]
async fn outcome_stats_counts_success_blocked_and_failures() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    // 3 successes.
    for c in [10, 20, 30] {
        h.send(wt::sample_event("a", c));
    }
    // 1 cap-blocked (decision=blocked, outcome=cap_blocked).
    let mut blocked = wt::sample_event("a", 5);
    blocked.decision_str = "blocked".into();
    blocked.outcome = spendwall_core::Outcome::CapBlocked;
    h.send(blocked);
    // 2 upstream errors (decision=allowed, outcome=upstream_error).
    for _ in 0..2 {
        let mut err = wt::sample_event("a", 0);
        err.outcome = spendwall_core::Outcome::UpstreamError;
        h.send(err);
    }
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let stats = q.outcome_stats(Utc::now() - Duration::hours(1), &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(stats.total, 6);
    assert_eq!(stats.success, 3);
    assert_eq!(stats.blocked, 1);
    // Failures: upstream_error (2) ahead of cap_blocked (1), descending.
    assert_eq!(stats.failures[0].outcome, "upstream_error");
    assert_eq!(stats.failures[0].count, 2);
    let by: std::collections::HashMap<_, _> =
        stats.failures.iter().map(|f| (f.outcome.as_str(), f.count)).collect();
    assert_eq!(by.get("cap_blocked"), Some(&1));
    assert!(!by.contains_key("success"), "success must not appear in the failure breakdown");
}

#[tokio::test]
async fn export_rows_returns_metadata_projection_newest_first() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    let mut older = wt::sample_event("a1", 10);
    older.spend.ts = "2026-06-17T10:00:00Z".parse().unwrap();
    h.send(older);
    let mut newer = wt::sample_event("a2", 20);
    newer.spend.ts = "2026-06-17T11:00:00Z".parse().unwrap();
    h.send(newer);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows =
        q.export_rows(Utc::now() - Duration::days(3650), 100, &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(rows.len(), 2);
    // Newest first.
    assert_eq!(rows[0].agent_id, "a2");
    assert_eq!(rows[0].actual_cost_cents, Some(20));
    assert_eq!(rows[1].agent_id, "a1");
    assert_eq!(rows[0].provider, "openai");
    assert_eq!(rows[0].model.as_deref(), Some("gpt-4"));
}

#[tokio::test]
async fn events_filtered_combines_axes() {
    use spendwall_core::PeerInfo;
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);

    let mut acme = wt::sample_event("support-bot", 10);
    acme.spend.tags.insert("customer_id".into(), "acme".into());
    h.send(acme);
    h.send(wt::sample_event("support-bot", 5)); // same agent, no tag
    let mut research = wt::sample_event("research-agent", 7);
    research.peer = Some(PeerInfo { pid: 1, uid: 501, exe_path: None, app_label: Some("cursor".into()) });
    h.send(research);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let since = Utc::now() - Duration::hours(1);
    // No filters: every event in the window.
    assert_eq!(
        q.events_filtered(since, None, None, None, None, 100, &crate::TeamScope::admin())
            .await
            .unwrap()
            .len(),
        3
    );
    // Agent axis.
    assert_eq!(
        q.events_filtered(since, Some("support-bot"), None, None, None, 100, &crate::TeamScope::admin())
            .await
            .unwrap()
            .len(),
        2
    );
    // App axis (peer_app).
    assert_eq!(
        q.events_filtered(since, None, Some("cursor"), None, None, 100, &crate::TeamScope::admin())
            .await
            .unwrap()
            .len(),
        1
    );
    // Agent AND tag combine to a single row.
    let rows = q
        .events_filtered(
            since,
            Some("support-bot"),
            None,
            Some("customer_id"),
            Some("acme"),
            100,
            &crate::TeamScope::admin(),
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn latency_percentiles_nearest_rank_over_window() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 256);
    // 10 rows with duration_ms 10,20,...,100; ttft_ms is half each.
    for i in 1..=10i64 {
        let mut ev = wt::sample_event("lat", i);
        ev.duration_ms = Some(i * 10);
        ev.spend.ttft_ms = Some(i * 5);
        h.send(ev);
    }
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let since = Utc::now() - Duration::hours(1);
    let p = q.latency_percentiles(since, &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(p.total_count, 10);
    assert_eq!(p.ttft_count, 10);
    // n=10, nearest-rank index floor(p*(n-1)) on ascending [10..100]:
    //   p50 -> idx 4 -> 50; p90 -> idx 8 -> 90; p99 -> idx 8 -> 90.
    assert_eq!(p.total_p50_ms, Some(50));
    assert_eq!(p.total_p90_ms, Some(90));
    assert_eq!(p.total_p99_ms, Some(90));
    // ttft is half: idx 4 -> 25; idx 8 -> 45.
    assert_eq!(p.ttft_p50_ms, Some(25));
    assert_eq!(p.ttft_p90_ms, Some(45));
}

#[tokio::test]
async fn latency_percentiles_null_ttft_yields_none() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    // Rows with duration but NULL ttft (non-streaming/buffered shape).
    for i in 1..=3i64 {
        let mut ev = wt::sample_event("buf", i);
        ev.duration_ms = Some(i * 100);
        ev.spend.ttft_ms = None;
        h.send(ev);
    }
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let since = Utc::now() - Duration::hours(1);
    let p = q.latency_percentiles(since, &crate::TeamScope::admin()).await.unwrap();
    assert_eq!(p.total_count, 3);
    assert!(p.total_p50_ms.is_some());
    // No streaming rows -> ttft sample is empty -> all None.
    assert_eq!(p.ttft_count, 0);
    assert_eq!(p.ttft_p50_ms, None);
    assert_eq!(p.ttft_p90_ms, None);
    assert_eq!(p.ttft_p99_ms, None);
}

/// Tier 2 §6.2 query-layer confidentiality: `TeamScope` filters every read.
/// Seed three rows — team 1, team 2, and NULL (unassigned) — then prove:
///   - admin sees all three;
///   - `Teams([1])` sees ONLY team 1 (never team 2, never NULL);
///   - `Teams([])` (no membership) sees NOTHING (fail closed).
#[tokio::test]
async fn team_scope_filters_period_total_and_per_agent() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    // team_id is set directly on the SpendEvent (bypassing agent_assignments).
    let mut t1 = wt::sample_event("a-t1", 100);
    t1.spend.team_id = Some(1);
    let mut t2 = wt::sample_event("a-t2", 200);
    t2.spend.team_id = Some(2);
    let null_row = wt::sample_event("a-null", 400); // team_id None
    h.send(t1);
    h.send(t2);
    h.send(null_row);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let since = Utc::now() - Duration::hours(1);

    // Admin: everything (100 + 200 + 400).
    assert_eq!(q.period_total(since, &crate::TeamScope::Admin).await.unwrap(), 700);
    assert_eq!(q.per_agent(since, 50, &crate::TeamScope::Admin).await.unwrap().len(), 3);

    // Team 1 only: just the 100 row; team 2 and NULL are invisible.
    let only_t1 = crate::TeamScope::Teams(vec![1]);
    assert_eq!(q.period_total(since, &only_t1).await.unwrap(), 100);
    let rows = q.per_agent(since, 50, &only_t1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].agent_id, "a-t1");

    // No membership: nothing (NOT the NULL row, NOT anything).
    let none = crate::TeamScope::Teams(vec![]);
    assert_eq!(q.period_total(since, &none).await.unwrap(), 0);
    assert!(q.per_agent(since, 50, &none).await.unwrap().is_empty());
    assert!(q.export_rows(since, 50, &none).await.unwrap().is_empty());
}
