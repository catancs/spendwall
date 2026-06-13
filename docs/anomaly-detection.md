# Spend-anomaly detection

Spendwall watches each agent's spending and flags statistical outliers. It is
an **observability** feature: detection is **advisory only — it never changes a
policy decision and never blocks a request.** Caps and approvals do the
blocking; anomaly detection just tells you when an agent's spend looks unusual.

## What it does

Two complementary detectors share one per-agent statistical model:

1. **Per-event cost outlier** — *inline, advisory.* On the proxy hot path (and
   on `/v1/policy/check`), each call's estimated cost is compared against the
   agent's typical per-call cost. A clear outlier is surfaced on the response
   without delaying or altering it.
2. **Per-agent daily-spend seasonal spike** — *background tick, alerting.* A
   periodic task sums each agent's spend for the current day and compares it to
   what that agent normally spends *on that day of the week*. A runaway day
   raises an alert and a panel notification.

## The model, in plain terms

Each agent has an **EWMA** (exponentially-weighted moving average) of its
mean and variance — recent activity counts more than old activity, so the
baseline adapts as an agent's normal behaviour drifts. A value is flagged when
it sits more than `sensitivity_k` standard deviations above the mean
(a one-sided high-side z-score test).

The daily detector keeps a **separate baseline per day-of-week** (Monday has
its own baseline, Tuesday its own, and so on). This captures weekly
seasonality: a normally-busy Monday is judged against other Mondays, not
against a quiet weekend, so routine weekday peaks don't read as anomalies.

## Where anomalies surface

| Surface | Detector | What you see |
|---|---|---|
| `x-spendwall-anomaly: cost_outlier` response header (proxy) | event-cost | present on the proxied response when the call's cost is an outlier |
| `anomaly` field on `/v1/policy/check` JSON | event-cost | `{ "kind": "cost_outlier", "z_score": <f64>, "observed_cents": <int> }` (absent when not anomalous) |
| `SpendAnomaly` alert (Slack / Email) | daily-spend | fires over the existing `[alerts]` rail (see [docker.md](deploy/docker.md) for setup) |
| Panel "Spend anomalies" list — `GET /api/anomalies` | both | recent detections, newest first |
| Live `anomaly_detected` WebSocket event | both | pushed to the panel as detections occur, for in-place UI updates |

The header and the `/v1/policy/check` `anomaly` field are **advisory metadata
attached to an otherwise-normal allowed response.** The request still goes
through. Nothing about the policy decision changes.

## Warm-up

A baseline must accumulate at least `min_observations` samples before it can
flag anything. Until then the detector stays silent — a fresh install, a new
agent, or a newly-seen day-of-week bucket produces **no detections** until it
has seen enough normal traffic to know what "normal" looks like. This is by
design: it prevents false alarms during the period when the baseline is still
being learned.

## Configuration

All knobs live under the `[anomaly]` section of `config.toml`. Every field has
a `SPENDWALL_ANOMALY_*` environment-variable override (handy for container
deployments). Defaults are conservative — useful out of the box without false
alarms.

| `[anomaly]` field | Env override | Default | Meaning |
|---|---|---|---|
| `enabled` | `SPENDWALL_ANOMALY_ENABLED` | `true` | Master switch. When `false`, no detection runs and nothing is surfaced. |
| `ewma_alpha` | `SPENDWALL_ANOMALY_EWMA_ALPHA` | `0.3` | EWMA smoothing factor (0–1). Higher = the baseline adapts faster to recent activity; lower = smoother, slower to react. |
| `sensitivity_k` | `SPENDWALL_ANOMALY_SENSITIVITY_K` | `3.0` | How many standard deviations above the mean counts as an anomaly. Higher = fewer, more extreme flags. |
| `min_observations` | `SPENDWALL_ANOMALY_MIN_OBSERVATIONS` | `20` | Samples a baseline needs before it can flag (the warm-up gate). |
| `tick_interval_secs` | `SPENDWALL_ANOMALY_TICK_INTERVAL_SECS` | `300` | How often the background daily-spend tick runs. |
| `alert_cooldown_secs` | `SPENDWALL_ANOMALY_ALERT_COOLDOWN_SECS` | `3600` | Minimum gap between daily-spend reports for the same agent (see note below). |

Example:

```toml
[anomaly]
enabled = true
ewma_alpha = 0.3
sensitivity_k = 3.0
min_observations = 20
tick_interval_secs = 300
alert_cooldown_secs = 3600
```

Env overrides take precedence over the file and are applied at startup; an
unparseable value is ignored (the file/default value stands).

## Known limitations and behaviour notes

These are intentional design trade-offs. Documented here so they don't surprise
you in production.

- **`alert_cooldown_secs` governs both the alert cadence *and* the daily-spend
  audit granularity.** A daily-spend spike is one *ongoing* condition for the
  rest of the day, not a stream of discrete events. So a sustained runaway
  produces exactly **one** detection row + one alert + one panel event **per
  cooldown window, per agent** — not one per tick. Widening the cooldown to
  quiet noisy alerts also *coarsens the daily-spend audit trail* for the same
  reason. (Inline per-event cost outliers are not rate-limited this way — each
  call is a genuinely distinct event.)
- **The inline cost-outlier check compares *estimated* cost against a baseline
  built from *actual* settled cost.** The estimate is the only cost figure
  known before the response is sent, and in practice estimate ≈ actual, so this
  is a deliberate and accurate-enough approximation rather than a bug.
- **Baselines are per-agent, not per-model or per-provider.** An agent that mixes
  a cheap model and an expensive one has a single blended baseline. If you want
  per-model granularity, split the work across distinct agent IDs.
- **The background tick keeps a small in-memory watermark** of folded days that
  grows on the order of agents-per-day over a long-running process. This is
  negligible at expected scale; it resets on restart and is guarded by a
  restart-safe persisted check so a same-day restart never double-counts.
