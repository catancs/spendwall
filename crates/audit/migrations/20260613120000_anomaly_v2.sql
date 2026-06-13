-- Replace the unused percentile-shaped anomaly_baselines with an EWMA-shaped
-- table, and add an append-only detections log. The old table has no readers
-- or writers in the codebase, so dropping it is safe.
DROP TABLE IF EXISTS anomaly_baselines;

CREATE TABLE anomaly_baselines (
    agent_id     TEXT    NOT NULL,
    kind         TEXT    NOT NULL,   -- 'event_cost' | 'daily_spend'
    bucket       TEXT    NOT NULL,   -- '' for event_cost; '0'..'6' (Mon=0) for daily_spend
    ewma_mean    REAL    NOT NULL,
    ewma_var     REAL    NOT NULL,
    sample_count INTEGER NOT NULL,
    updated_at   TEXT    NOT NULL,
    PRIMARY KEY (agent_id, kind, bucket)
);

CREATE TABLE anomaly_detections (
    id                  TEXT PRIMARY KEY,
    ts                  TEXT NOT NULL,
    agent_id            TEXT NOT NULL,
    kind                TEXT NOT NULL,   -- 'event_cost' | 'daily_spend'
    severity            TEXT NOT NULL,   -- 'info' | 'warning' | 'critical'
    observed_cents      INTEGER NOT NULL,
    baseline_mean_cents INTEGER NOT NULL,
    z_score             REAL NOT NULL,
    message             TEXT NOT NULL,
    request_id          TEXT,            -- set for event_cost; NULL for daily_spend
    window_start        TEXT             -- set for daily_spend; NULL for event_cost
);

CREATE INDEX idx_anomaly_detections_ts ON anomaly_detections(ts);
CREATE INDEX idx_anomaly_detections_agent ON anomaly_detections(agent_id, ts);
