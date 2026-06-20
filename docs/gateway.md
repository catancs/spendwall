# Multi-provider gateway

Spendwall's gateway routes proxied requests across **pools of redundant
upstreams**, with weighted load balancing, automatic failover, health tracking,
and an opt-in response cache. It is **same-wire-format only**: it never
translates between provider dialects — the wire format is fixed by the endpoint
the client hits (`/v1/messages` → Anthropic, `/v1/chat/completions` → OpenAI).
The gateway only chooses *where within that wire format* a request goes (which
account / region / base URL / key).

**Inert by default.** With no `gateway.toml` — or when no rule matches a
request — behavior is identical to a plain single-upstream proxy. The gateway is
purely additive; you opt in by writing pools and rules.

## Quick start

Create `gateway.toml` next to your other config files (`caps.toml`,
`pricing.toml`, …):

```toml
# A pool groups redundant upstreams that speak ONE wire format.
[[pool]]
name  = "anthropic-prod"
wire  = "anthropic"          # "anthropic" | "openai"
cache = false                # opt-in response cache (see "Caching" below)

  [[pool.member]]
  base_url = "https://api.anthropic.com"
  weight   = 3               # weighted load-balancing weight (default 1)

  [[pool.member]]
  base_url = "https://my-anthropic-mirror.internal"
  weight   = 1
  # Per-member header overrides — e.g. a different account key for this upstream.
  headers  = { "x-api-key" = "sk-ant-mirror-..." }

  [pool.health]
  active         = true       # background liveness probing for this pool
  probe_path     = "/v1/models"
  interval_secs  = 30
  fail_threshold = 3          # consecutive failures that open the circuit
  open_secs      = 60         # how long a member stays out of rotation

# Rules are evaluated top-to-bottom; the FIRST match wins.
[[rule]]
match = { model = "claude-*", agent = "batch-*", tag = { env = "prod" } }
pool  = "anthropic-prod"

[cache]
max_entries = 1000
ttl_secs    = 300
```

Edit it live from the panel (**Gateway** card) or by hand — the daemon
hot-reloads `gateway.toml`. The panel writes the file with `0600` permissions
because member `headers` may contain upstream API keys.

## How routing works

For each request the gateway:

1. **Matches a rule.** Rules are tried in file order; the first whose predicate
   matches wins. A rule matches when the pool's `wire` equals the request's wire
   **and** every predicate field matches:
   - `model` — glob against the request model (`*` is the only wildcard, e.g.
     `claude-*`, `*turbo*`). Omitted ⇒ matches any model.
   - `agent` — glob against the `Spendwall-Agent` header. Omitted ⇒ any.
   - `tag` — *all-of*: every listed `key = value` must be present and equal in
     the request's `Spendwall-Tag-*` headers.
   - An empty `match = {}` is the catch-all.
2. **No rule matched ⇒ default.** The request takes the existing single-upstream
   path (`[providers.<wire>].upstream_base`). This is the inert default.
3. **Selects a member** of the matched pool by **smooth weighted round-robin**
   over the currently-healthy members (the nginx SWRR algorithm — deterministic,
   weight-proportional).
4. **Builds a failover order**: the SWRR pick first, then the remaining healthy
   members by descending weight.

### Failover

On a **retryable** failure the gateway advances to the next member in the
failover order:

- connection error, timeout, HTTP `429`, or any `5xx` ⇒ retry next member.
- any other `4xx` ⇒ returned to the caller as-is (it's the caller's error; not
  retried).
- all members exhausted or circuit-open ⇒ `503 { "error": "all upstreams unavailable" }`.

**Streaming caveat:** failover can only happen before the first byte. Once a
streamed (SSE) response has begun, an upstream error is passed through unchanged
— a partially-streamed response cannot be retried on another upstream.

### Health tracking

Each member has a circuit breaker: `closed → (fail_threshold consecutive
failures) → open → (open_secs) → half-open → (success) → closed`. Open members
are skipped by the load balancer.

- **Passive:** real request outcomes feed the breaker automatically.
- **Active** (`[pool.health] active = true`): a background task probes each
  member's `probe_path` every `interval_secs` and feeds the breaker, so a cold
  or recovered upstream is detected without waiting for live traffic.

> **Reload ceiling:** active probes are started once at daemon startup. Changing
> `active` / `interval_secs` / `probe_path` requires a restart to take effect.
> Pool/member/rule and cache changes hot-reload normally.

## Caching (opt-in) — and the privacy trade-off

The response cache is **off by default** and must be enabled per pool with
`cache = true`. Sizing is global (`[cache] max_entries`, `ttl_secs`).

Spendwall is otherwise **content-free by contract**: the audit DB, spend events,
and Prometheus metrics never store request or response bodies. **The response
cache is the one component that stores content**, so it is deliberately
constrained:

- **In-memory only.** Never written to disk; dropped on shutdown.
- **Never audited or logged.** A cache hit emits a content-free spend event with
  `cost = 0` and a `cache_hit = true` tag — no body, consistent with the
  content-free guarantee. Nothing flows into the audit DB or metrics.
- **Non-streaming, 2xx only.** Streaming requests bypass the cache entirely;
  only successful non-streaming responses are stored.
- **Keyed on request content** — `(wire, path, model, exact request body)`.
  Identical requests share a cache entry, so the cache is **shared across
  callers**. Because a cached response is a deterministic function of the
  (shared) request, no caller-private data crosses tenants — but enabling the
  cache is an explicit decision to retain response content in memory. Leave it
  off unless you have a deterministic, repeat-heavy workload (e.g. eval runs).

### Request ordering

```
kill switch → cache → policy/caps → route → failover → (store)
```

- The **kill switch is checked first**: an engaged kill switch halts all egress,
  including serving from cache.
- A **cache hit bypasses spend caps** — it incurs no provider spend, so charging
  it would be wrong — but never the kill switch.
- Spend policy (caps, approvals) runs only on a real upstream call.

## Management

- **Panel:** the **Gateway** card shows each pool's members with live health
  badges, the ordered rule list, and cache stats; edit the full config as JSON
  and save (validated server-side).
- **API:** `GET /api/gateway` → `{ config, pools_status, cache_stats }`;
  `PUT /api/gateway` replaces the config (validated + hot-reloaded + persisted
  to `gateway.toml`).
- **File:** hand-edit `gateway.toml`; the daemon hot-reloads pools/rules/cache.

## Not supported (v1)

Cross-provider wire translation; caching of streaming responses; per-rule (vs
per-pool) cache toggles; retrying requests already accepted upstream (only
pre-first-byte connection/`5xx`/`429` retries).
