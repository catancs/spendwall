-- Tier 2 Phase 1 (RBAC core): add a global role to every user.
--
-- DEFAULT 'admin' is load-bearing for upgrade safety: an M2-shaped DB whose
-- `users` rows predate this column gets backfilled to `admin`, so existing
-- single-tenant installs keep working with zero config and NO lockout. New
-- users created without an explicit role also default to `admin` at the SQL
-- layer (the application layer passes the role explicitly). Valid values are
-- 'admin' | 'member' | 'viewer' (enforced in the app layer, not via a CHECK,
-- to keep forward-compat with future roles a migration might add).
ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT 'admin';
