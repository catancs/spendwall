-- Tier 2 Phase 2A (Teams): multi-tenant visibility + permission isolation.
--
-- Three new tables + a denormalized `team_id` on `spend_events`. The column is
-- written at ingest (see crates/audit/src/writer.rs + the proxy/sdk paths) so
-- every analytics read stays a single indexed range scan with no hot-path join
-- (design §5.3). A NULL `team_id` means "unassigned" = admin-only visibility,
-- which is the fail-closed default: an unattributed spend never leaks into a
-- team's view and never hides from admins.

-- A team is just a named bucket. `id` is the FK target for memberships,
-- agent assignments, and the spend_events column.
CREATE TABLE teams (
    id          INTEGER PRIMARY KEY,
    name        TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    created_at  TEXT    NOT NULL,   -- RFC3339 UTC
    updated_at  TEXT    NOT NULL
);

-- Many-to-many user↔team membership. A user can be in several teams; their
-- effective capability in each is their GLOBAL role (no per-membership role
-- this milestone — design §4). Both FKs cascade so deleting a user or a team
-- removes the membership rows.
CREATE TABLE team_members (
    team_id  INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    user_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (team_id, user_id)
);

CREATE INDEX idx_team_members_user ON team_members(user_id);

-- Maps a spending agent to its owning team — the proxy-path attribution source
-- (design §5.3 step 2). The proxy forwards the caller's upstream provider key
-- and is NOT virtual-key authed, so attribution is by agent_id. An agent with
-- no row here produces NULL-team (unassigned) spend.
CREATE TABLE agent_assignments (
    agent_id  TEXT    PRIMARY KEY,
    team_id   INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE
);

-- Denormalized team attribution on every spend row, written at ingest. NULL =
-- unassigned (admin-only). The composite index keeps the per-team range scans
-- (`WHERE team_id IN (...) AND ts >= ?`) cheap, mirroring idx_spend_events_ts.
ALTER TABLE spend_events ADD COLUMN team_id INTEGER NULL;
CREATE INDEX idx_spend_events_team_ts ON spend_events(team_id, ts);
