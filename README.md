<div align="center">

# Spendwall

**A local-first spending firewall for AI agents.**<br>
Meter every LLM request, keep the ledger on your own machine, and stop an agent before it spends money you didn't plan to spend.

[Quickstart](#quickstart) · [Configuration](#configuration) · [Architecture](docs/ARCHITECTURE.md) · [Gateway](docs/gateway.md) · [Changelog](CHANGELOG.md) · [Security](SECURITY.md)

<img src="docs/media/demo.webp" alt="Terminal demo: Spendwall starts, a 5 cent cap is added, the first agent request passes and the second is blocked with HTTP 402" width="860">

</div>

I built Spendwall because I kept handing agents an API key and then just sort of hoping. An agent stuck in a loop doesn't get bored or tired, it just keeps calling the model -> and the first place you notice is the bill, usually a day too late (guilty myself, more than once). Provider dashboards are good at telling you what already happened, but they can't say no on your behalf while it is happening.

So Spendwall sits on your own machine, between the agent and the provider. Every request gets priced before it goes out, written to a local ledger, and checked against caps you set, which can alert, block, or hold the request until a human approves it. There is no cloud account behind it, which felt right for a tool whose whole job is watching money. What I still haven't worked out is where the line sits: how much autonomy you hand an agent before the budget stops being a guardrail and quietly becomes the thing that decides what it does.

## What it does

- **Transparent proxy** for the Anthropic Messages API (`/v1/messages`) and the OpenAI Chat Completions, Responses and Completions APIs. Point `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` at it; no code changes. Streaming (SSE) is metered too.
- **Spend caps** per agent, provider, model glob, app, virtual key, tag or team, over rolling or calendar windows, with three actions: `alert`, `block` (HTTP 402) or `require_approval` (human-in-the-loop).
- **Kill switch** per agent or for everything, plus RPM/TPM **rate limits** (HTTP 429).
- **Local ledger** in SQLite: every allowed, blocked, rate-limited or cancelled request, with tokens, estimated and actual cost, latency and time-to-first-token. No prompt or response content is stored.
- **Web control panel** (React, embedded in the daemon) with spend over time, breakdowns by agent / app / model / provider / key, caps with time-to-breach forecasts, pending approvals and anomalies. CSV export.
- **Anomaly detection** (EWMA baselines) for single-call outliers and daily spend spikes, with Slack, email and webhook alerts.
- **SDKs and MCP**: TypeScript and Python clients (with OpenAI, Anthropic, LangChain and Vercel AI wrappers) and an MCP server exposing `get_remaining_budget`, `get_spend_forecast`, `estimate_cost` and `request_preapproval`.
- **Team mode** when you need it: virtual keys with budgets, users with roles, teams, OIDC SSO. Solo use on loopback stays password-free.
- **Multi-provider gateway** (opt-in): weighted pools of same-format upstreams with failover, health checks and a response cache.
- **Exports** content-free metrics to Prometheus (`/metrics`) and OpenTelemetry (OTLP).

<table>
  <tr>
    <td><img src="docs/media/panel-overview.webp" alt="Panel header: 24h spend, pending approvals, blocked spends and anomalies"></td>
    <td><img src="docs/media/panel-caps.webp" alt="Caps card with block, require-approval and alert caps and their forecasts"></td>
  </tr>
  <tr>
    <td><img src="docs/media/panel-spend.webp" alt="Hourly spend chart and breakdowns by agent, app, model and provider"></td>
    <td><img src="docs/media/panel-gated.webp" alt="A pending approval, gated (blocked) activity and two detected anomalies"></td>
  </tr>
</table>

<sub>Panel screenshots come from <code>spendwall demo</code>, which seeds a fictional scenario. No real keys or traffic.</sub>

## How it works

```mermaid
flowchart LR
    A["Agent"] -->|"HTTP :4748"| P["Proxy"]
    S["SDK / MCP"] -->|"policy check<br/>Unix socket"| C
    P --> C{"Caps · rate limits<br/>kill switch"}
    C -->|"allowed"| U["Anthropic / OpenAI"]
    C -->|"over budget"| B["402, or wait<br/>for approval"]
    U --> L[("SQLite ledger")]
    B --> L
    L --> D["Panel :4747<br/>alerts · anomalies"]
```

A request comes in, Spendwall reads the model, estimates input tokens and prices the call from `pricing.toml` (a bundled price table is the fallback). The policy actor checks every matching cap against its spend window and either lets the request through, blocks it with a structured `402`, or parks it until someone approves. Allowed requests go upstream unchanged, the real `usage` from the response is recorded, and the panel updates live over a WebSocket. The details are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Install

Spendwall is pre-1.0. It runs on macOS and Linux; Windows compiles in CI but is untested at runtime.

**From source** (recommended). Needs Rust 1.92 (pinned in `rust-toolchain.toml`) and Node 18+ for the panel:

```bash
git clone https://github.com/catancs/spendwall && cd spendwall
npm --prefix ui ci && npm --prefix ui run build   # panel bundle, embedded into the daemon at compile time
cargo build --release
export PATH="$PWD/target/release:$PATH"           # spendwall, spendwall-daemon, spendwall-mcp
```

Skip the `ui` step and a release build fails with a message telling you to run it (a debug build only warns, and its panel stays blank).

**Packages**: `pip install spendwall` and `npm install @spendwall/client` ship the SDKs with a bundled daemon. There's also a Homebrew formula (`brew install catancs/tap/spendwall`) and prebuilt binaries on the [releases page](https://github.com/catancs/spendwall/releases).

## Quickstart

See it first, with no API keys and no upstream calls. This seeds a fictional 24 hours of spend into `~/.spendwall-demo` and opens the panel:

```bash
spendwall demo
spendwall stop --dir ~/.spendwall-demo   # when you're done
```

Then for real:

```bash
spendwall start                          # daemon; creates ~/.spendwall on first run
spendwall caps add --id daily --period 1d --limit-cents 500 --action block
export ANTHROPIC_BASE_URL=http://127.0.0.1:4748
export OPENAI_BASE_URL=http://127.0.0.1:4748/v1   # note the /v1 for OpenAI clients
# run your agent, Claude Code or script as usual
spendwall panel                          # http://127.0.0.1:4747
spendwall ls --by agent --since 1d
```

Name your agents with a `Spendwall-Agent: <id>` request header (anything without it is recorded as `anonymous`). Extra `Spendwall-Tag-<key>: <value>` headers become tags you can scope caps on. Spendwall strips these headers before forwarding upstream.

For the SDK and MCP paths, see [docs/quickstart.md](docs/quickstart.md). The demo in the GIF above is reproducible with [`docs/media/demo/demo.tape`](docs/media/demo/demo.tape) against a fake upstream.

## Configuration

Everything lives in `~/.spendwall/` (override with `--dir` or `SPENDWALL_DIR`). `spendwall init` writes commented defaults.

| File | What it holds | Reload |
| --- | --- | --- |
| `config.toml` | listeners, upstream URLs, fail-open policy, alerts, anomaly, auth, OIDC, observability | hot |
| `caps.toml` | spend caps | hot |
| `ratelimits.toml` | request / token rate limits | hot |
| `pricing.toml` | cents per 1M input/output tokens per model (globs allowed) | hot |
| `gateway.toml` | optional upstream pools and routing rules | hot |
| `auth.toml` | machine-managed: socket bearer token and virtual keys (mode 0600) | hot |
| `labels.toml` | executable path → app label | restart |

A cap is a scope, a window, a limit and an action:

```toml
# caps.toml
[[cap]]
id          = "daily-org"
period      = "1d"           # 1h, 1d, 7d, 30d
limit_cents = 5000           # $50/day across everything
action      = "block"        # alert | block | require_approval

[[cap]]
id          = "research-monthly"
period      = "30d"
reset       = "monthly"      # optional: daily | weekly | monthly (calendar, UTC); default is a rolling window
limit_cents = 20000
action      = "require_approval"

  [cap.scope]                # all set fields must match; omit the table for a global cap
  agent_id   = "research-agent"
  provider   = "anthropic"
  model_glob = "claude-opus-*"
```

Caps also scope on `app`, `key_id` and `tags`. The panel, `spendwall caps add|list|rm` and hand edits all write the same file. Unknown models price at zero, so keep `pricing.toml` current if you rely on caps for models the bundled table doesn't know.

Environment variables are optional and mostly override `config.toml`; [.env.example](.env.example) lists them. Two worth knowing: `ANTHROPIC_API_KEY` lets the daemon use Anthropic's `count_tokens` endpoint for exact pre-flight estimates (otherwise it falls back to a bytes/4 heuristic), and `OPENAI_API_KEY` enables usage reconciliation against OpenAI's usage API.

## Supported providers

| Provider | Endpoints | Notes |
| --- | --- | --- |
| Anthropic | `POST /v1/messages` | streaming and non-streaming |
| OpenAI | `POST /v1/chat/completions`, `/v1/responses`, `/v1/completions` | `stream_options.include_usage` is injected so streams report usage |
| Any compatible upstream | same endpoints | set `providers.*.upstream_base`, or use gateway pools |
| Stripe | `invoice.finalized` webhooks | ingested into the ledger over the local socket |

The gateway does not translate between API formats: `/v1/messages` always speaks Anthropic, `/v1/chat/completions` always speaks OpenAI.

## Project layout

```
bin/
  spendwall/           CLI: start/stop, caps, keys, users, ls, demo, doctor
  spendwall-daemon/    wires every crate into one process
  spendwall-mcp/       MCP server over stdio
crates/
  core/                shared types: events, decisions, scopes, peer identity
  config/              config.toml schema, pricing, tokenizers, file watchers
  policy/              policy actor, caps, counters, rate limits, kill switch, forecasts
  proxy/               Anthropic + OpenAI reverse proxy, streaming metering
  gateway/             pools, load balancing, failover, health, cache
  sdk_api/             Unix-socket API for SDKs, MCP and the CLI
  approvals/           require_approval holds and grants
  audit/               SQLite ledger, migrations, reconciliation, retention, metrics
  alerts/              Slack / email / webhook delivery with dead-lettering
  anomaly/             EWMA baselines and spike detection
  auth/                bearer, virtual keys, users, sessions, teams
  panel/               panel HTTP API, WebSocket, OIDC, embedded UI
  mcp/                 MCP tool implementations
  integration/         end-to-end tests
ui/                    React panel (Vite)
sdk/                   TypeScript and Python SDKs
deploy/helm/           Helm chart;  Dockerfile + docker-compose.yml for containers
```

## Development

```bash
cargo test --workspace       # includes the end-to-end suite in crates/integration
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

CI runs those on macOS and Linux, a Windows compile check and `cargo deny`. See [CONTRIBUTING.md](CONTRIBUTING.md).

More docs: [quickstart](docs/quickstart.md) · [architecture](docs/ARCHITECTURE.md) · [gateway](docs/gateway.md) · [anomaly detection](docs/anomaly-detection.md) · [bundled daemon](docs/bundled-daemon.md) · [Docker](docs/deploy/docker.md) · [Kubernetes](docs/deploy/kubernetes.md)

## Licence

[Apache-2.0](LICENSE)
