# Spendwall architecture

Spendwall is one local daemon (`spendwall-daemon`) plus a CLI (`spendwall`) and an MCP shim (`spendwall-mcp`). The daemon owns every listener, the policy state and the SQLite ledger, so all of a machine's agents share one set of caps, one ledger and one panel. This document describes how the pieces fit, based on the code in this repository.

## Components

```mermaid
flowchart TB
    subgraph clients["Clients"]
        AG["Agents and tools<br/>(Claude Code, scripts, SDK wrappers)"]
        SDK["TS / Python SDK"]
        MCPC["MCP host"]
        CLI["spendwall CLI"]
        BR["Browser"]
    end

    subgraph daemon["spendwall-daemon"]
        PX["proxy<br/>HTTP :4748"]
        GW["gateway<br/>pools, failover, cache"]
        SA["sdk_api<br/>Unix socket + bearer"]
        PN["panel<br/>HTTP :4747 + WebSocket"]
        PA["policy actor<br/>caps, counters, rate limits, kill switch"]
        AP["approvals"]
        AU["audit writer<br/>batched inserts"]
        AN["anomaly ticker"]
        AL["alerts dispatcher"]
        RC["reconcilers"]
        CW["file watchers<br/>config, caps, pricing, gateway, auth"]
    end

    DB[("spendwall.db<br/>SQLite")]
    UP["Upstream providers"]
    EXT["Slack / SMTP / webhook"]

    AG --> PX
    SDK --> SA
    MCPC --> MCPB["spendwall-mcp"] --> SA
    CLI --> SA
    BR --> PN
    PX --> GW --> UP
    PX --> PA
    SA --> PA
    PX --> AP
    SA --> AP
    PX --> AU
    SA --> AU
    AU --> DB
    AP --> DB
    PN --> DB
    AN --> DB
    RC --> DB
    AN --> AL
    PX --> AL
    AL --> EXT
    CW --> PA
    CW --> GW
```

| Piece | Crate | Role |
| --- | --- | --- |
| Proxy | `crates/proxy` | Axum reverse proxy for `/v1/messages`, `/v1/chat/completions`, `/v1/responses`, `/v1/completions`. Prices, checks policy, forwards, meters the response (including SSE streams). |
| Gateway | `crates/gateway` | Optional routing of a request to one of several same-format upstreams: weighted choice, retries and failover, circuit-style health, active probes, response cache. Inert without rules. |
| SDK API | `crates/sdk_api` | HTTP over a Unix socket (named pipe on Windows) with a bearer token: policy check, snapshot, forecast, pricing lookup, spend observe, approvals, users/sessions, Stripe webhook. Captures peer credentials (pid, uid, executable) on accept. |
| Policy | `crates/policy` | A single task (actor) owns caps and spend-window counters and answers evaluation requests over an mpsc channel. Also rate limits, kill switch, cap forecasts and the `caps.toml` / `ratelimits.toml` readers and writers. |
| Approvals | `crates/approvals` | `require_approval` holds: creates a pending approval, waits for a decision, consumes pre-approved grants. |
| Audit | `crates/audit` | Ledger schema and migrations, the batched writer, queries for the panel and CLI, reconciliation, retention, Prometheus and OpenTelemetry recording. |
| Alerts | `crates/alerts` | Slack, SMTP email and generic webhook delivery with a dead-letter table. |
| Anomaly | `crates/anomaly` | EWMA baselines per agent; flags single-call cost outliers and daily spend spikes. Advisory only. |
| Auth | `crates/auth` | Bearer and virtual keys (`auth.toml`), password users (bcrypt), sessions, roles, teams, login rate limiting. |
| Panel | `crates/panel` | Panel JSON API, WebSocket event feed, login/setup/OIDC, and the React build from `ui/dist` embedded with `rust-embed`. |
| Config | `crates/config` | `config.toml` schema and defaults, environment overrides, pricing table with bundled defaults, tokenizers, hot-reload watchers. |
| Core | `crates/core` | Shared types: `SpendEvent`, `PolicyDecision`, `ScopePredicate`, ids, peer identity, tag redaction. |
| MCP | `crates/mcp`, `bin/spendwall-mcp` | MCP server (stdio, optional HTTP) with `get_remaining_budget`, `get_spend_forecast`, `estimate_cost`, `request_preapproval`. Talks to the daemon over the socket. |
| Daemon | `bin/spendwall-daemon` | Wiring: loads config, opens the pool, runs migrations, spawns every task under supervision, handles shutdown and the pid file. |
| CLI | `bin/spendwall` | `init`, `start`, `stop`, `status`, `panel`, `doctor`, `ls`, `caps`, `key`, `user`, `session`, `demo`. |

## Request lifecycle (proxy path)

```mermaid
sequenceDiagram
    autonumber
    participant A as Agent
    participant P as Proxy :4748
    participant G as Gateway
    participant R as Policy actor
    participant H as Approvals
    participant U as Upstream
    participant W as Audit writer
    participant D as Panel (WebSocket)

    A->>P: POST /v1/messages (Spendwall-Agent, Spendwall-Tag-*)
    P->>P: parse model, read agent id and tags
    alt kill switch engaged for agent
        P->>W: audit kill_switched
        P-->>A: 499
    end
    P->>G: route(request)
    alt cache hit
        G-->>P: cached response
        P->>W: audit cache_hit (cost 0)
        P-->>A: cached body
    end
    P->>P: estimate input tokens, price from pricing table
    P->>R: rate limit check
    alt over limit
        P->>W: audit rate_limited
        P-->>A: 429 with Retry-After
    end
    P->>R: evaluate(SpendRequest)
    alt Blocked
        P->>W: audit blocked
        P-->>A: 402 spendwall_blocked (cap id, projected, limit)
    else ApprovalRequired
        P->>H: consume an existing grant, or create approval and wait (5 min)
        H-->>P: granted / denied / timeout
        Note over P,A: denied -> 402, timeout -> 504
    end
    P->>U: forward (Spendwall headers stripped)
    U-->>P: response or SSE stream
    P->>P: read usage, compute actual cost
    P-->>A: response, unchanged
    P->>W: audit allowed (tokens, cost, latency, TTFT)
    W->>D: SpendObserved
```

The OpenAI handlers share the same `serve` path. For streamed OpenAI chat completions the proxy injects `stream_options.include_usage = true` so the final chunk carries usage.

SDK and MCP callers take a different entry: they call `POST /v1/policy/check` on the socket before making their own provider call and report the result with `POST /v1/spend/observe`. The SDK wrappers do this for you in `observe`, `advisory` or `enforce` mode.

## Policy evaluation

A cap is `{ id, scope, period, limit_cents, action, reset, team_id }`. Caps come from `caps.toml` plus synthetic caps derived from virtual-key budgets in `auth.toml`; the two sets are swapped independently when their files change.

```mermaid
flowchart TD
    S["SpendRequest<br/>agent, provider, model, app, key, tags, team, estimated cents"] --> M{"cap matches?<br/>scope AND team filter"}
    M -->|no| N["skip cap"]
    M -->|yes| W["used = spend in window<br/>(rolling, or since UTC day / week / month start)"]
    W --> X{"used + estimate > limit?"}
    X -->|no| AP{"crosses 80%?"}
    AP -->|yes| APR["mark approaching"]
    AP -->|no| NEXT["next cap"]
    X -->|yes| ACT{"action"}
    ACT -->|block| B["return Blocked immediately"]
    ACT -->|alert| AL["add to alert caps, continue"]
    ACT -->|require_approval| RQ["add to approval caps, continue"]
    N --> NEXT
    APR --> NEXT
    AL --> NEXT
    RQ --> NEXT
    NEXT --> END["Allowed or ApprovalRequired<br/>then add estimate to every matching counter"]
```

Rules worth knowing:

- Every set scope axis must match (conjunction). `model_glob` supports a trailing `*`; `"*"` on an axis means any value. A cap that names `app` or `key_id` never matches a request without one, and proxy traffic has neither.
- A cap with a `team_id` binds only to requests resolved to that team. Global caps bind to everything.
- The first `block` cap that would be exceeded wins. `alert` and `require_approval` accumulate.
- Counters are incremented optimistically with the estimate. Actual cost is recorded on the ledger row when the response arrives. The counters live only in memory: a daemon restart starts every window empty.
- Estimates: input tokens come from Anthropic's `count_tokens` endpoint (falling back to bytes/4) or a local tokenizer for OpenAI; output is assumed at 1024 (Anthropic) or 512 (OpenAI) tokens. A model missing from both the operator and bundled price tables prices at zero and so never trips a cap.
- Rate limits (`ratelimits.toml`) are sliding windows on request count and/or tokens with the same scope predicate, checked before caps.
- If the policy actor is unreachable the proxy fails open by default (`fail_open.proxy_on_policy_unavailable = true`); MCP and Stripe paths fail closed.

## Data model and storage

Everything persistent sits in `<dir>/spendwall.db` (SQLite through `sqlx`, migrations in `crates/audit/migrations`). Configuration stays in TOML files next to it so it can be hand-edited and versioned.

```mermaid
erDiagram
    spend_events {
        text id PK
        text ts
        text agent_id
        text provider
        text model
        text source
        int input_tokens
        int output_tokens
        int estimated_cost_cents
        int actual_cost_cents
        text decision
        text binding_caps
        text tags
        int upstream_status
        int duration_ms
        int ttft_ms
        text outcome
        text peer_app
        int team_id
    }
    approvals ||--o{ approval_consumptions : "drawn down by"
    approvals {
        text id PK
        text agent_id
        text requested_action
        int estimated_cost_cents
        text scope_predicate
        text status
        int remaining_cents
        text expires_at
    }
    approval_consumptions {
        text id PK
        text approval_id FK
        text request_id
        int amount_cents
        text source
    }
    anomaly_baselines ||--o{ anomaly_detections : produces
    anomaly_baselines {
        text agent_id
        real ewma_mean
        real ewma_var
    }
    anomaly_detections {
        text agent_id
        text kind
        text severity
        int observed_cents
    }
    users ||--o{ sessions : has
    users ||--o{ team_members : "belongs to"
    teams ||--o{ team_members : has
    teams ||--o{ agent_assignments : owns
    users {
        text username PK
        text password_hash
        text role
        int external
    }
    sessions {
        text id PK
        text username FK
        text expires_at
    }
    teams {
        int id PK
        text name
    }
    team_members {
        int team_id FK
        text username FK
    }
    agent_assignments {
        text agent_id PK
        int team_id FK
    }
    alert_deliveries {
        int id PK
        text channel
        text status
    }
    alert_deadletter {
        int id PK
        text payload
    }
    stripe_wallets {
        text id PK
    }
```

The diagram simplifies column lists; the migrations are the source of truth. Notes:

- `spend_events` is the ledger. One row per request, whatever the outcome (`success`, `cap_blocked`, `rate_limited`, approval outcomes, upstream errors, client cancellation). It never stores prompts, responses or API keys. Tag values can be redacted before insert via `[redaction]` in `config.toml`.
- The audit writer receives events on a bounded channel and inserts in batches of up to 64. Rows older than `retention.spend_events_keep_days` (default 365) are pruned.
- Reconcilers run every `reconciliation.interval_secs` (default 30): OpenAI usage backfill when `OPENAI_API_KEY` is set, a stale-row check for Anthropic, and Stripe invoice ingestion.
- Files in the data dir: `config.toml`, `caps.toml`, `ratelimits.toml`, `pricing.toml`, `gateway.toml`, `labels.toml`, `auth.toml` (0600), `spendwall.sock` (0600), `spendwall.pid`.

## Interfaces

| Listener | Default | Auth |
| --- | --- | --- |
| Proxy | `127.0.0.1:4748` | none; the client's own provider key passes through |
| Panel + panel API + WebSocket | `127.0.0.1:4747` | open on loopback until a user exists; login (sessions, CSRF, optional OIDC) otherwise |
| SDK API | `<dir>/spendwall.sock` | bearer token or virtual key from `auth.toml` |
| MCP HTTP | `127.0.0.1:4749`, off | via the socket client |
| Prometheus `/metrics` | `127.0.0.1:9090`, off | none |
| OTLP export | off | n/a |

## Threat model and limits

What Spendwall is for: stopping your own agents from spending more than you allowed, and keeping a record of what they spent. It is a guardrail for cooperative software, not a sandbox.

- **Bypass is trivial for a hostile agent.** Anything that can reach the provider directly, or read the real API key, can skip the proxy. Put the provider key only where the proxy path is the one being used, or use virtual keys on the SDK path.
- **Proxy traffic is identified by headers.** `Spendwall-Agent` is self-declared; an agent can claim another id. The proxy port has no authentication and binds to loopback by default; binding it elsewhere exposes your upstream credentials to whoever can reach it.
- **Socket trust.** The SDK API is guarded by a 0600 socket and a bearer token in a 0600 file. Peer credentials attribute spend to an executable but are not an authorization boundary.
- **Panel.** Password-free only on loopback with no users. Off loopback the daemon requires a setup wizard and login; put it behind TLS (see the Caddy example in `docker-compose.yml`) and set `trusted_proxies` only to your proxy's CIDR.
- **Estimates, not invoices.** Blocking decisions use pre-flight estimates. Long outputs can exceed the estimate, so the real spend in a window can end slightly above a cap. Prices are only as current as `pricing.toml`.
- **Fail-open defaults.** If the policy engine or audit store is unavailable, proxied traffic still flows by default. Flip `fail_open.*` if you prefer outages to overspend.
- **What leaves the machine.** Proxied requests go to the configured upstream. For Anthropic requests the daemon also posts the request body to the upstream's `count_tokens` endpoint for estimation (authenticated with the daemon's `ANTHROPIC_API_KEY` if set). Alerts go to the channels you configure, OTLP metrics to your collector if enabled, and the OpenAI reconciler calls the usage API when `OPENAI_API_KEY` is set. Nothing else.
- **State.** Spend-window counters live in memory and are not rebuilt from the ledger, so a restart resets every cap's window. Treat caps as best-effort across restarts.
- **Scope.** No provider-format translation, no prompt inspection or content filtering, Windows untested at runtime.

## Repository map

```
bin/spendwall/              CLI (commands.rs is the bulk: init, demo seeding, caps/key/user management)
bin/spendwall-daemon/       wire.rs builds the whole process; supervised.rs restarts panicked tasks
bin/spendwall-mcp/          stdio MCP entry point
crates/*/src/*_tests.rs     unit tests next to the code they test
crates/integration/tests/   end-to-end tests that spawn a real daemon
crates/audit/migrations/    SQLite schema
ui/                         React + Vite panel; `npm run build` writes ui/dist, embedded at compile time (release builds fail if it is missing)
sdk/typescript, sdk/python  client SDKs and wrappers, with their own tests
deploy/helm/                Helm chart
docs/                       quickstart, gateway, anomaly detection, bundled daemon, deploy guides
scripts/                    smoke tests and release helpers
```

## Testing

- `cargo test --workspace` runs the unit tests in every crate plus the end-to-end suite in `crates/integration` (it spawns daemons with wiremock upstreams). Plain `cargo test` skips the integration crate via `default-members`.
- CI (`.github/workflows/ci.yml`) runs `cargo fmt --check`, `cargo clippy -D warnings`, a Helm appVersion check, `cargo nextest` on macOS and Ubuntu, `cargo check` for Windows and `cargo deny`. `sdk.yml` covers the SDKs.
- `scripts/smoke-*.sh` are manual smoke tests for packaging, compose, kind and streaming.
- `spendwall demo` seeds a deterministic scenario that exercises every panel card without network access.
