use crate::AuditPool;
use spendwall_core::{AuditEvent, RedactionConfig};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{error, warn};

pub struct AuditWriter;

/// Proxy-path team attribution cache (Tier 2 §5.3 step 2). The audit writer is
/// the single choke point every spend event flows through, so it is where the
/// proxy path's `team_id = agent_assignments[agent_id]` is resolved (the proxy
/// has no key identity, only `agent_id`). The SDK/UDS path sets `team_id` off
/// the resolved key BEFORE the event reaches the writer, so the writer only
/// fills it when it is still `None` — it never overrides a key-scoped team.
///
/// `agent_assignments` is tiny (one row per assigned agent) and changes rarely,
/// so the whole map is cached and refreshed on a short TTL rather than queried
/// per event. A NULL/absent assignment leaves `team_id = None` = admin-only
/// (fail-closed).
struct AgentTeamCache {
    pool: AuditPool,
    map: HashMap<String, i64>,
    loaded_at: Option<Instant>,
    ttl: Duration,
}

impl AgentTeamCache {
    fn new(pool: AuditPool) -> Self {
        Self { pool, map: HashMap::new(), loaded_at: None, ttl: Duration::from_secs(5) }
    }

    /// Refresh the map if it has never loaded or the TTL elapsed. A query
    /// failure logs and keeps the stale map (availability over freshness for an
    /// advisory attribution; a leak is impossible since IN-filters exclude any
    /// stale-but-still-valid team the user is in).
    async fn maybe_refresh(&mut self) {
        let stale = self.loaded_at.map(|t| t.elapsed() >= self.ttl).unwrap_or(true);
        if !stale {
            return;
        }
        match sqlx::query_as::<_, (String, i64)>("SELECT agent_id, team_id FROM agent_assignments")
            .fetch_all(&self.pool)
            .await
        {
            Ok(rows) => {
                self.map = rows.into_iter().collect();
                self.loaded_at = Some(Instant::now());
            }
            Err(e) => warn!("agent_assignments refresh failed (keeping stale map): {e}"),
        }
    }

    fn team_for(&self, agent_id: &str) -> Option<i64> {
        self.map.get(agent_id).copied()
    }
}

#[derive(Clone)]
pub struct AuditWriterHandle(mpsc::Sender<AuditEvent>);

impl AuditWriterHandle {
    pub fn send(&self, ev: AuditEvent) {
        if let Err(e) = self.0.try_send(ev) {
            warn!("audit mpsc full or closed: {e}");
        }
    }

    /// Clone the underlying mpsc sender so cross-crate consumers (sdk_api,
    /// proxy) can `try_send` directly. The handle wrapper kept its custom
    /// `send` API for in-process callers; this exposes the raw sender for
    /// fire-and-forget use behind an `Arc<AuditEventTx>`.
    pub fn sender(&self) -> mpsc::Sender<AuditEvent> {
        self.0.clone()
    }
}

impl AuditWriter {
    /// Spawn an audit writer with no redaction. Existing call sites
    /// (tests, integration harness) keep working unchanged; new code
    /// should prefer `spawn_with_redaction` when a `RedactionConfig` is
    /// available so audit rows are redacted before they hit disk.
    pub fn spawn(pool: AuditPool, capacity: usize) -> (JoinHandle<()>, AuditWriterHandle) {
        Self::spawn_with_redaction(pool, capacity, Arc::new(RedactionConfig::default()))
    }

    /// Same as `spawn` but applies the given redaction config to each
    /// event's tag map before binding it to the SQL INSERT. The flush
    /// loop holds the Arc; redaction is applied per-row inside `flush`.
    pub fn spawn_with_redaction(
        pool: AuditPool,
        capacity: usize,
        redaction: Arc<RedactionConfig>,
    ) -> (JoinHandle<()>, AuditWriterHandle) {
        let (tx, mut rx) = mpsc::channel::<AuditEvent>(capacity);
        let join = tokio::spawn(async move {
            let batch_size = 64;
            let mut buf: Vec<AuditEvent> = Vec::with_capacity(batch_size);
            // Proxy-path team attribution cache (Tier 2 §5.3). Shares the writer's
            // pool; refreshed on a TTL inside `flush`.
            let mut team_cache = AgentTeamCache::new(pool.clone());
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {
                        if !buf.is_empty() { flush(&pool, &mut buf, &redaction, &mut team_cache).await; }
                    }
                    msg = rx.recv() => {
                        match msg {
                            Some(ev) => {
                                buf.push(ev);
                                if buf.len() >= batch_size {
                                    flush(&pool, &mut buf, &redaction, &mut team_cache).await;
                                }
                            }
                            None => {
                                if !buf.is_empty() { flush(&pool, &mut buf, &redaction, &mut team_cache).await; }
                                break;
                            }
                        }
                    }
                }
            }
        });
        (join, AuditWriterHandle(tx))
    }
}

async fn flush(
    pool: &AuditPool,
    buf: &mut Vec<AuditEvent>,
    redaction: &RedactionConfig,
    team_cache: &mut AgentTeamCache,
) {
    // Refresh the agent→team map once per flush (TTL-gated, so most flushes are
    // a no-op) before resolving any proxy-path attribution below.
    team_cache.maybe_refresh().await;
    let mut tx = match pool.begin().await {
        Ok(t) => t,
        Err(e) => {
            error!("audit begin failed: {e}");
            buf.clear();
            return;
        }
    };
    for mut ev in buf.drain(..) {
        // Proxy-path team attribution (Tier 2 §5.3): if no upstream path set a
        // team (SDK key scope), fall back to the agent's assignment. Unresolved
        // stays None = unassigned (admin-only). Never overrides a key team.
        if ev.spend.team_id.is_none() {
            ev.spend.team_id = team_cache.team_for(ev.spend.agent_id.as_str());
        }
        // Emit content-free operational metrics (counts/tokens/cost/latency)
        // for every event before it is persisted. This is the single choke
        // point every spend event flows through (proxy + sdk_api), so it is the
        // right place to record. No-op until the daemon installs a global
        // Prometheus recorder. Labels are bounded (provider/model/outcome only)
        // — see `metrics_record` for the cardinality contract. Recorded before
        // the DB insert so a transient insert failure still reflects that the
        // request happened.
        crate::metrics_record::record_event(&ev);

        // Apply tag redaction before serializing to JSON. See
        // `core::redaction` for why this is the right boundary
        // (in-memory cap evaluation already happened upstream).
        redaction.apply(&mut ev.spend.tags);

        // peer_* columns are populated when the request arrived over UDS
        // and peer-cred capture succeeded. NULL otherwise — see migration
        // 20260507180000_add_peer_info.sql for the contract.
        let (peer_pid, peer_uid, peer_exe, peer_app) = match &ev.peer {
            Some(p) => (Some(p.pid as i64), Some(p.uid as i64), p.exe_path.clone(), p.app_label.clone()),
            None => (None, None, None, None),
        };
        let res = sqlx::query(
            "INSERT INTO spend_events (id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, decision, binding_caps, tags, request_id, upstream_status,
             duration_ms, outcome, peer_pid, peer_uid, peer_exe, peer_app, ttft_ms, team_id)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(id) DO NOTHING")
            .bind(ev.spend.request_id.as_str())
            .bind(ev.spend.ts.to_rfc3339())
            .bind(ev.spend.agent_id.as_str())
            .bind(&ev.spend.provider)
            .bind(ev.spend.model.as_deref())
            .bind(serde_json::to_string(&ev.spend.source).unwrap().trim_matches('"').to_string())
            .bind(ev.spend.input_tokens)
            .bind(ev.spend.output_tokens)
            .bind(ev.spend.estimated_cost_cents)
            .bind(ev.spend.actual_cost_cents)
            .bind(&ev.decision_str)
            .bind(serde_json::to_string(&ev.binding_caps).unwrap_or_else(|_| "[]".into()))
            .bind(serde_json::to_string(&ev.spend.tags).unwrap_or_else(|_| "{}".into()))
            .bind(ev.spend.request_id.as_str())
            .bind(ev.upstream_status)
            .bind(ev.duration_ms)
            .bind(serde_json::to_string(&ev.outcome).unwrap().trim_matches('"').to_string())
            .bind(peer_pid)
            .bind(peer_uid)
            .bind(peer_exe)
            .bind(peer_app)
            .bind(ev.spend.ttft_ms)
            .bind(ev.spend.team_id)
            .execute(&mut *tx).await;
        if let Err(e) = res {
            error!("audit insert failed: {e}");
        }
    }
    if let Err(e) = tx.commit().await {
        error!("audit commit failed: {e}");
    }
}
