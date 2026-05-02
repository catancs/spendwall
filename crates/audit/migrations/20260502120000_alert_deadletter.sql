CREATE TABLE alert_deadletter (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  ts              TEXT    NOT NULL,
  alert_kind      TEXT    NOT NULL,
  severity        TEXT    NOT NULL,
  transport       TEXT    NOT NULL,
  attempts        INTEGER NOT NULL,
  payload_json    TEXT    NOT NULL,
  last_error      TEXT    NOT NULL,
  resolved_ts     TEXT
);

CREATE INDEX alert_deadletter_unresolved_idx
  ON alert_deadletter(transport, ts)
  WHERE resolved_ts IS NULL;
