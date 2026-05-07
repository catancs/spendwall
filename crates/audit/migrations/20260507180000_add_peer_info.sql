-- Per-process attribution: which app/binary made each request.
--
-- Captured at UDS accept via getpeereid + LOCAL_PEERPID (macOS) or
-- SO_PEERCRED (Linux); resolved to a human label via the curated table
-- in `core::peer::CURATED_LABELS` plus optional user overrides at
-- `~/.spendwall/labels.toml`.
--
-- All columns nullable: pre-existing rows get NULL, and any future event
-- arriving via a non-UDS path (Stripe webhooks, internal reconciliation,
-- legacy proxy traffic) records NULL too. Per-app caps treat NULL as
-- "anonymous" — caps with an explicit `app =` constraint never bind to
-- anonymous requests (fail-closed; see ScopePredicate::matches).
ALTER TABLE spend_events ADD COLUMN peer_pid INTEGER;
ALTER TABLE spend_events ADD COLUMN peer_uid INTEGER;
ALTER TABLE spend_events ADD COLUMN peer_exe TEXT;
ALTER TABLE spend_events ADD COLUMN peer_app TEXT;

-- Supports `spendwall ls --by app` and per-app cap sums. Partial-index
-- on non-NULL peer_app keeps the index small (anonymous rows aren't
-- relevant to per-app queries) and lookups O(log N) over the labeled
-- subset.
CREATE INDEX idx_spend_events_peer_app_ts ON spend_events(peer_app, ts)
  WHERE peer_app IS NOT NULL;
