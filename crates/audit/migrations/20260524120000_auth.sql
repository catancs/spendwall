-- M2 multi-user auth: replace placeholder users + sessions tables with the
-- real multi-user auth schema (id INTEGER PK, pw_hash, COLLATE NOCASE, cascade).
DROP INDEX IF EXISTS idx_sessions_expires;
DROP TABLE IF EXISTS sessions;
DROP TABLE IF EXISTS users;

CREATE TABLE users (
    id          INTEGER PRIMARY KEY,
    username    TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    pw_hash     TEXT    NOT NULL,
    created_at  TEXT    NOT NULL,   -- RFC3339 UTC
    updated_at  TEXT    NOT NULL
);

CREATE TABLE sessions (
    id           TEXT    PRIMARY KEY,          -- 32 random bytes, hex (64 chars)
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at   TEXT    NOT NULL,
    expires_at   TEXT    NOT NULL,
    last_seen_at TEXT    NOT NULL
);

CREATE INDEX idx_sessions_user    ON sessions(user_id);
CREATE INDEX idx_sessions_expires ON sessions(expires_at);
