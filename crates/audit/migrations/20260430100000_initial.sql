CREATE TABLE spend_events (
    id              TEXT PRIMARY KEY,
    ts              TEXT NOT NULL,
    agent_id        TEXT NOT NULL,
    provider        TEXT NOT NULL,
    model           TEXT,
    source          TEXT NOT NULL,
    input_tokens    INTEGER,
    output_tokens   INTEGER,
    estimated_cost_cents INTEGER NOT NULL,
    actual_cost_cents    INTEGER,
    decision        TEXT NOT NULL,
    binding_caps    TEXT NOT NULL DEFAULT '[]',
    tags            TEXT NOT NULL DEFAULT '{}',
    request_id      TEXT,
    upstream_status INTEGER,
    duration_ms     INTEGER,
    outcome         TEXT NOT NULL,
    schema_version  INTEGER NOT NULL DEFAULT 1
) WITHOUT ROWID;

CREATE INDEX idx_spend_events_ts          ON spend_events(ts);
CREATE INDEX idx_spend_events_agent_ts    ON spend_events(agent_id, ts);
CREATE INDEX idx_spend_events_decision_ts ON spend_events(decision, ts) WHERE decision != 'allowed';
CREATE INDEX idx_spend_events_provider_ts ON spend_events(provider, ts);

CREATE TABLE approvals (
    id                  TEXT PRIMARY KEY,
    created_at          TEXT NOT NULL,
    resolved_at         TEXT,
    expires_at          TEXT NOT NULL,
    agent_id            TEXT NOT NULL,
    requested_action    TEXT NOT NULL,
    estimated_cost_cents INTEGER NOT NULL,
    justification       TEXT,
    scope_predicate     TEXT NOT NULL,
    ttl_seconds         INTEGER NOT NULL DEFAULT 300,
    status              TEXT NOT NULL,
    resolver_user_id    TEXT,
    consumed_by_event_id TEXT REFERENCES spend_events(id)
);

CREATE INDEX idx_approvals_status_created ON approvals(status, created_at);
CREATE INDEX idx_approvals_expires        ON approvals(expires_at) WHERE status = 'pending';

CREATE TABLE alert_deliveries (
    id              TEXT PRIMARY KEY,
    created_at      TEXT NOT NULL,
    channel_id      TEXT NOT NULL,
    event_kind      TEXT NOT NULL,
    event_ref       TEXT NOT NULL,
    status          TEXT NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    last_attempt_at TEXT,
    error           TEXT
);

CREATE INDEX idx_alert_deliveries_status ON alert_deliveries(status, last_attempt_at);

CREATE TABLE stripe_wallets (
    id                  TEXT PRIMARY KEY,
    created_at          TEXT NOT NULL,
    agent_id            TEXT NOT NULL,
    scope_predicate     TEXT NOT NULL,
    spend_limit_cents   INTEGER,
    stripe_customer_id  TEXT NOT NULL,
    enabled             INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE anomaly_baselines (
    agent_id    TEXT NOT NULL,
    window      TEXT NOT NULL,
    p50_cents   INTEGER,
    p95_cents   INTEGER,
    p99_cents   INTEGER,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (agent_id, window)
);

CREATE TABLE sessions (
    id          TEXT PRIMARY KEY,
    created_at  TEXT NOT NULL,
    expires_at  TEXT NOT NULL,
    user_id     TEXT NOT NULL,
    ip          TEXT,
    user_agent  TEXT
);

CREATE INDEX idx_sessions_expires ON sessions(expires_at);

CREATE TABLE users (
    id          TEXT PRIMARY KEY,
    username    TEXT NOT NULL UNIQUE,
    bcrypt_hash TEXT NOT NULL,
    role        TEXT NOT NULL DEFAULT 'admin',
    created_at  TEXT NOT NULL,
    last_login  TEXT
);
