//! Per-cap spend forecasting (M4 F1/F2).
//!
//! Caps are evaluated over **rolling windows** spanning `[now-period, now]`, so
//! there is no "elapsed since period start" — the forecast is **rate-based**,
//! not elapsed-based. The trailing-window average run-rate
//! (`used_cents / period_secs`) projects a time-to-breach: *if spend continues
//! at the trailing average rate, cumulative usage reaches the limit in this many
//! seconds.* This needs zero extra audit queries — everything comes from the
//! policy snapshot. (EWMA-weighting for recent acceleration is the spec's v1.1
//! follow-up and is intentionally not built here.)
//!
//! Lives in `policy` (next to [`crate::SerializableCap`]) so both the panel
//! (`GET /api/forecast`) and the MCP `get_spend_forecast` tool can compute it
//! from the same snapshot without duplicating the math.

use serde::Serialize;

/// One forecast row — the pinned wire contract for `GET /api/forecast` and the
/// MCP `get_spend_forecast` tool.
#[derive(Debug, Clone, Serialize)]
pub struct CapForecast {
    pub id: String,
    pub period: String,
    pub limit_cents: i64,
    pub used_cents: i64,
    pub remaining_cents: i64,
    pub pct_used: f64,
    /// Trailing-window average run-rate × 86400, rounded to whole cents/day.
    pub rate_cents_per_day: i64,
    /// Integer seconds until the trailing-rate projection hits the limit, or
    /// `null` when there is no finite projection (zero rate or nothing left).
    pub eta_to_breach_secs: Option<i64>,
    /// One of `"over" | "at_risk" | "on_track"`.
    pub status: String,
}

/// Compute a [`CapForecast`] from a cap's snapshot fields, assuming a **rolling**
/// window. Pure and total: a malformed `period` (or a non-positive `limit_cents`)
/// falls back softly to an `on_track` row with a zero rate and no eta rather than
/// panicking.
///
/// This is the historical entry point and its signature is a pinned wire contract
/// (called from the panel and the MCP `get_spend_forecast` route). For
/// calendar-aligned caps prefer [`forecast_cap_calendar`], which bounds `at_risk`
/// to time-until-reset; `forecast_cap` delegates to it with no reset horizon.
pub fn forecast_cap(
    id: &str,
    period: &str,
    limit_cents: i64,
    used_cents: i64,
    remaining_cents: i64,
) -> CapForecast {
    forecast_cap_calendar(id, period, limit_cents, used_cents, remaining_cents, None)
}

/// Like [`forecast_cap`], but `reset_horizon_secs` (when `Some`) is the number of
/// seconds until the calendar window resets. For a calendar cap the meaningful
/// `at_risk` horizon is *time until the budget resets*, not the full `period`
/// duration — so we flag `at_risk` when the projected eta-to-breach lands before
/// the next reset. The run-rate / eta math is unchanged: it stays elapsed-rate
/// based (`used_cents` over the window length), exactly as in rolling mode.
///
/// `None` ⇒ rolling behavior (horizon == `period`), identical to the original.
pub fn forecast_cap_calendar(
    id: &str,
    period: &str,
    limit_cents: i64,
    used_cents: i64,
    remaining_cents: i64,
    reset_horizon_secs: Option<i64>,
) -> CapForecast {
    let base = CapForecast {
        id: id.to_string(),
        period: period.to_string(),
        limit_cents,
        used_cents,
        remaining_cents,
        pct_used: 0.0,
        rate_cents_per_day: 0,
        eta_to_breach_secs: None,
        status: "on_track".to_string(),
    };

    // Guard: a non-positive limit can't be over/at-risk and pct_used is undefined.
    if limit_cents <= 0 {
        return base;
    }

    // A malformed period can't yield a meaningful rate — fall back softly.
    let period_secs = match crate::Period::parse(period) {
        Ok(p) => p.0.as_secs(),
        Err(_) => return base,
    };

    let pct_used = used_cents as f64 / limit_cents as f64;

    // Already at/over the limit: "over", no projection.
    if used_cents >= limit_cents {
        return CapForecast { pct_used, status: "over".to_string(), ..base };
    }

    // Trailing-window average run-rate. `period_secs == 0` would be a degenerate
    // cap; treat its rate as zero (no projection) rather than dividing by zero.
    let avg_rate = if period_secs == 0 { 0.0 } else { used_cents as f64 / period_secs as f64 };
    let rate_cents_per_day = (avg_rate * 86_400.0).round() as i64;

    let eta_to_breach_secs = if remaining_cents > 0 && avg_rate > 0.0 {
        Some((remaining_cents as f64 / avg_rate).round() as i64)
    } else {
        None
    };

    // Horizon for the `at_risk` test: time-until-reset for a calendar cap, else
    // the full rolling period. `at_risk` means "projected to breach before the
    // window's edge" — for a calendar budget that edge is the next reset.
    let horizon_secs = reset_horizon_secs.unwrap_or(period_secs as i64);
    let status = match eta_to_breach_secs {
        Some(e) if e <= horizon_secs => "at_risk",
        _ => "on_track",
    };

    CapForecast { pct_used, rate_cents_per_day, eta_to_breach_secs, status: status.to_string(), ..base }
}

#[cfg(test)]
#[path = "forecast_tests.rs"]
mod forecast_tests;
