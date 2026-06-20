use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use spendwall_core::{Action, CapId, ScopePredicate};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PolicyError {
    #[error("invalid period: {0}")]
    InvalidPeriod(String),
    #[error("invalid cap action: {0} (want alert|block|require_approval)")]
    InvalidAction(String),
    #[error("invalid budget limit_cents: {0} (must be > 0)")]
    InvalidLimit(i64),
    #[error("key id not usable as a cap id: {0} (allowed: a-z A-Z 0-9 _ -)")]
    InvalidKeyId(String),
    #[error("policy mailbox closed")]
    MailboxClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Period(#[serde(with = "humantime_serde")] pub Duration);

mod humantime_serde {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;
    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        let secs = d.as_secs();
        let out = if secs.is_multiple_of(86_400) {
            format!("{}d", secs / 86_400)
        } else if secs.is_multiple_of(3600) {
            format!("{}h", secs / 3600)
        } else {
            format!("{secs}s")
        };
        s.serialize_str(&out)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let s: String = Deserialize::deserialize(d)?;
        super::Period::parse(&s).map(|p| p.0).map_err(serde::de::Error::custom)
    }
}

impl Period {
    pub fn parse(s: &str) -> Result<Self, PolicyError> {
        let s = s.trim();
        let (num, unit) = s.split_at(s.len().saturating_sub(1));
        let n: u64 = num.parse().map_err(|_| PolicyError::InvalidPeriod(s.into()))?;
        let secs = match unit {
            "s" => n,
            "m" => n * 60,
            "h" => n * 3600,
            "d" => n * 86_400,
            _ => return Err(PolicyError::InvalidPeriod(s.into())),
        };
        Ok(Self(Duration::from_secs(secs)))
    }
}

/// How a cap's spending window resets.
///
/// `Rolling` (the default) keeps the historical behavior exactly: the window is
/// the trailing `[now - period, now]` interval driven by the cap's `period`
/// duration. The calendar variants instead count spend since the start of the
/// current UTC calendar **day** / ISO **week** (Monday 00:00) / **month** (1st
/// 00:00) — aligning with how market tools (TrueFoundry, OpenRouter, provider
/// consoles) and real billing cycles reset budgets.
///
/// For the calendar variants the cap's `period` **duration is irrelevant to the
/// window math** — the boundary is computed from the wall clock, not `period`.
/// `period` is still required on the struct (kept for back-compat parsing and so
/// the forecast/snapshot have a horizon to display), but it does not affect which
/// spend is counted when `reset != Rolling`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetReset {
    /// Trailing `[now - period, now]` window (historical default).
    #[default]
    Rolling,
    /// Since 00:00:00 UTC of the current calendar day.
    Daily,
    /// Since Monday 00:00:00 UTC of the current ISO week.
    Weekly,
    /// Since the 1st at 00:00:00 UTC of the current calendar month.
    Monthly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cap {
    pub id: CapId,
    /// Defaulted so operators can omit `scope` for global caps that match
    /// every request (the canonical kill-switch / org-wide budget shape).
    /// `ScopePredicate::default()` returns all-`None` axes, which `matches`
    /// treats as no constraint.
    #[serde(default)]
    pub scope: ScopePredicate,
    pub period: Period,
    pub limit_cents: i64,
    pub action: Action,
    #[serde(default)]
    pub alert_channels: Vec<String>,
    /// Opt-in calendar-aligned reset mode. Omitted in caps.toml ⇒ `Rolling`
    /// (`#[serde(default)]`), so every existing cap keeps its trailing-window
    /// behavior and the on-disk format stays backward compatible.
    #[serde(default, skip_serializing_if = "BudgetReset::is_rolling")]
    pub reset: BudgetReset,
    /// Optional team scope (Tier 2). Mirrors `KeyRecord::team_id` exactly: the
    /// owning team for cap management + panel visibility. A member may manage a
    /// cap only when this is one of their teams; a non-admin's cap listing and
    /// forecast are filtered to their teams. `None` = global/unassigned, which
    /// only an admin may manage or see (fail-closed, same as a NULL-team key or
    /// `spend_events.team_id IS NULL`). Persisted in `caps.toml` as `team_id`.
    ///
    /// ENFORCEMENT NOTE: this field is ownership/visibility metadata ONLY. It is
    /// NOT consulted by the policy engine when matching caps to spend — a cap
    /// still limits whatever its `scope` matches regardless of `team_id`. See the
    /// `// TODO(tier2-followup)` in `evaluate.rs` for what team-aware enforcement
    /// would entail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<i64>,
}

/// Start of the current UTC calendar day (00:00:00) at or before `now`.
fn start_of_utc_day(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        // 00:00:00 UTC always exists and is unambiguous; the fallback only
        // guards the (impossible-for-UTC) `LocalResult::None/Ambiguous` arms.
        .unwrap_or(now)
}

/// Start of the current ISO week (Monday 00:00:00 UTC) at or before `now`.
fn start_of_utc_iso_week(now: DateTime<Utc>) -> DateTime<Utc> {
    // `weekday().num_days_from_monday()` is 0 for Monday … 6 for Sunday.
    let back = now.weekday().num_days_from_monday() as i64;
    start_of_utc_day(now) - ChronoDuration::days(back)
}

/// Start of the current UTC calendar month (1st, 00:00:00) at or before `now`.
fn start_of_utc_month(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0).single().unwrap_or(now)
}

impl Cap {
    /// How far back the cap's spend window starts, expressed as a [`Duration`]
    /// *before* `now`. This is the single place the rolling-vs-calendar choice is
    /// resolved into the trailing-`Duration` shape the [`crate::counter`] already
    /// understands, which is why `SpendWindowCounter::sum_in_window` did not need
    /// a new signature — callers compute this `Duration` and pass it through.
    ///
    /// * `Rolling`  → exactly `period` (historical, unchanged).
    /// * calendar   → `now - boundary`, clamped to `>= 0`. A clamp to zero would
    ///   only happen if `now` were before the boundary, which can't occur since
    ///   the boundary is derived from `now` itself.
    pub fn window_len(&self, now: DateTime<Utc>) -> Duration {
        let boundary = match self.reset {
            BudgetReset::Rolling => return self.period.0,
            BudgetReset::Daily => start_of_utc_day(now),
            BudgetReset::Weekly => start_of_utc_iso_week(now),
            BudgetReset::Monthly => start_of_utc_month(now),
        };
        (now - boundary).to_std().unwrap_or(Duration::ZERO)
    }

    /// Seconds until this cap's window *resets* (the next calendar boundary),
    /// measured from `now`. `None` for `Rolling`, which never resets as a step —
    /// it slides continuously, so "time until reset" is undefined. Used by the
    /// forecast to bound `at_risk` to the time actually remaining in a calendar
    /// budget period rather than the full `period` duration.
    pub fn secs_until_reset(&self, now: DateTime<Utc>) -> Option<i64> {
        let next = match self.reset {
            BudgetReset::Rolling => return None,
            BudgetReset::Daily => start_of_utc_day(now) + ChronoDuration::days(1),
            BudgetReset::Weekly => start_of_utc_iso_week(now) + ChronoDuration::weeks(1),
            BudgetReset::Monthly => {
                let (y, m) =
                    if now.month() == 12 { (now.year() + 1, 1) } else { (now.year(), now.month() + 1) };
                Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0).single().unwrap_or(now)
            }
        };
        Some((next - now).num_seconds().max(0))
    }
}

#[derive(Debug, Clone, Default)]
pub struct PolicyState {
    pub caps: Vec<Cap>,
    pub kill_switch_global: bool,
}

/// Read-only projection of `PolicyState` plus running counters, suitable for
/// serialisation to MCP / panel clients. Built by the policy actor in response
/// to `PolicyCommand::Snapshot`. Field names are stable wire contract — they
/// are consumed by the MCP `get_remaining_budget` tool and by the panel UI.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SerializableSnapshot {
    pub caps: Vec<SerializableCap>,
    pub kill_switch_global: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SerializableCap {
    pub id: String,
    /// Human-readable period (e.g. `"1d"`, `"1h"`). Mirrors the on-disk
    /// representation used by `Period`'s humantime serde implementation. For
    /// calendar caps this is still the configured `period` duration, but the
    /// `reset` field below is what actually governs the window — the panel
    /// shows `reset` (e.g. "monthly") in preference to `period` for those.
    pub period: String,
    pub limit_cents: i64,
    pub used_cents: i64,
    pub remaining_cents: i64,
    /// Lower-snake-case action — `alert` / `block` / `require_approval`.
    pub action: String,
    /// Calendar reset mode: `rolling` / `daily` / `weekly` / `monthly`. Stable
    /// wire field consumed by the panel Caps card. `rolling` for every legacy cap.
    pub reset: String,
    /// Seconds until the calendar window next resets, or `null` for rolling caps
    /// (which never reset as a discrete step). Lets the forecast bound `at_risk`
    /// to the time remaining in the current calendar budget period.
    pub secs_until_reset: Option<i64>,
}

impl BudgetReset {
    /// True for the default rolling mode — used to omit `reset` from serialized
    /// caps.toml so existing/panel-written files don't gain `reset = "rolling"`.
    pub fn is_rolling(&self) -> bool {
        matches!(self, BudgetReset::Rolling)
    }

    /// Lower-snake-case wire form, matching the serde rename used on-disk.
    pub fn as_str(&self) -> &'static str {
        match self {
            BudgetReset::Rolling => "rolling",
            BudgetReset::Daily => "daily",
            BudgetReset::Weekly => "weekly",
            BudgetReset::Monthly => "monthly",
        }
    }
}
