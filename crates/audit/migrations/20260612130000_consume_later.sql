-- Consume-later enforcement (M2 sub-project 5).
--
-- approvals is rebuilt (SQLite cannot drop a constraint in place) to remove
-- the consumed_by_event_id FK -> spend_events(id). Draws record the request
-- id at consumption time, BEFORE the spend event row is written at observe
-- time, so the FK (declared in the initial migration but never written until
-- now) would reject every exhausting draw under PRAGMA foreign_keys=ON. The
-- column keeps its name and semantics as an informational link
-- (== spend_events.id), matching approval_consumptions.request_id below.
--
-- remaining_cents: NULL until a human grants; then armed to estimated_cost_cents
-- and drawn down by consumptions. Pre-migration granted rows keep NULL and are
-- therefore never consumable (the human never approved a standing budget).
CREATE TABLE approvals_new (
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
    consumed_by_event_id TEXT,                               -- spend_events.id; event row lands later (observe)
    remaining_cents     INTEGER,
    valid_for_seconds   INTEGER NOT NULL DEFAULT 3600
);
INSERT INTO approvals_new
    (id, created_at, resolved_at, expires_at, agent_id, requested_action,
     estimated_cost_cents, justification, scope_predicate, ttl_seconds,
     status, resolver_user_id, consumed_by_event_id)
SELECT id, created_at, resolved_at, expires_at, agent_id, requested_action,
       estimated_cost_cents, justification, scope_predicate, ttl_seconds,
       status, resolver_user_id, consumed_by_event_id
FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_new RENAME TO approvals;

-- Recreate the initial-migration indexes dropped with the old table.
CREATE INDEX idx_approvals_status_created ON approvals(status, created_at);
CREATE INDEX idx_approvals_expires        ON approvals(expires_at) WHERE status = 'pending';

CREATE TABLE approval_consumptions (
    id           TEXT PRIMARY KEY,                          -- swc_<uuidv7>
    approval_id  TEXT NOT NULL REFERENCES approvals(id),
    request_id   TEXT,                                      -- spend_events.id; NULL until linked (SDK path)
    amount_cents INTEGER NOT NULL,
    consumed_at  TEXT NOT NULL,
    source       TEXT NOT NULL                              -- 'proxy' | 'sdk_check' | 'inline_hold'
);
CREATE INDEX idx_consumptions_approval ON approval_consumptions(approval_id);

-- The existing idx_approvals_expires is partial on status='pending'; the
-- granted sweep needs status+expires coverage.
CREATE INDEX idx_approvals_status_expires ON approvals(status, expires_at);
