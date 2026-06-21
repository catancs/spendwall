# Spendwall

**A local-first spending firewall for AI agents.** Spendwall sits transparently
in front of your LLM traffic, meters every request (tokens + cost), records a
full audit trail, and enforces spend limits — so an agent can't quietly run up
your bill. It runs as a single local daemon with a web control panel; nothing
leaves your machine except the upstream provider calls you already make.

## Why

- **See every dollar** — live per-request / per-model / per-provider / per-agent
  ledger, with CSV export and Prometheus + OpenTelemetry metrics.
- **Stop runaway spend** — caps with `alert` / `block` / `require_approval`
  actions, a global kill switch, RPM/TPM rate limits, and anomaly detection.
- **Drop-in** — a transparent Anthropic/OpenAI proxy (no code changes), plus
  TypeScript & Python SDKs and an MCP server.
- **Team-ready** — virtual keys with budgets, RBAC, multi-tenant teams, and OIDC
  SSO. Stays password-free for solo local use.
- **Multi-provider gateway** — same-format routing, load balancing, failover,
  health checks, and response caching.

<!-- TODO: add docs/images/panel.png — a screenshot of the control panel. -->

## Quickstart

New here? **[docs/quickstart.md](docs/quickstart.md)** gets any agent — proxy,
TypeScript/Python SDK, or MCP — metered in minutes. Or see it instantly with a
seeded demo (no API keys, no upstream calls):

```bash
cargo build --release && export PATH="$PWD/target/release:$PATH"
spendwall demo        # seeds a realistic scenario and opens http://127.0.0.1:4747
```

## Install

Spendwall is **pre-1.0**. Today, install by building from source:

```bash
cargo build --release          # binaries land in target/release
export PATH="$PWD/target/release:$PATH"
spendwall start                # starts the daemon (self-inits on first run)
spendwall panel                # opens http://127.0.0.1:4747
```

> **Python:** `pip install spendwall` is **live** (v0.1.0). Zero-install bundled
> daemon ships in the Linux x86-64 wheel today; other platforms install fine and
> fall back to a daemon on `PATH` (build it via `cargo build --release`, Homebrew,
> or the GitHub release binaries) — full per-platform wheels land in the next
> release.
> **TypeScript:** `npm install @spendwall/client` is **not on 0.1.0 yet** (npm
> publish pending) — use the source-checkout path in
> [docs/quickstart.md](docs/quickstart.md) for now.
> **Binaries:** prebuilt binaries + installers are attached to each
> [GitHub release](https://github.com/catancs/spendwall/releases).

## Multi-user / team mode

Spendwall ships with zero auth friction for solo, local use. Auth activates
automatically when either condition is met:

- the panel is bound to a **non-loopback** address (e.g. `0.0.0.0`), or
- the **first user account** is created via the setup wizard or the CLI.

On first access in either case the panel presents a **setup wizard** that
creates the initial admin and transitions the daemon into login mode. Every
subsequent request to a panel endpoint requires a valid session cookie.

**Solo loopback stays password-free** — if you run Spendwall on
`127.0.0.1` (the default) and have never created a user account, auth mode
remains `open` and no login is required.

**Managing users and sessions** (over the UDS bearer channel):

```
spendwall user add <username>      # create a new user (prompts for password)
spendwall user list                # list users with username and creation time
spendwall user passwd <username>   # change a user's password
spendwall user rm <username>       # remove a user (refused if it is the last one)
spendwall session list             # list active sessions
spendwall session revoke <id>      # forcibly invalidate a session
```

## Deploy

- **Docker Compose:** see [docs/deploy/docker.md](docs/deploy/docker.md)
- **Kubernetes (Helm):** see [docs/deploy/kubernetes.md](docs/deploy/kubernetes.md)

## Docs

- **Spend-anomaly detection:** see [docs/anomaly-detection.md](docs/anomaly-detection.md) — advisory cost-outlier and daily-spend spike detection, config knobs, and known limitations.
- **Bundled daemon binary:** see [docs/bundled-daemon.md](docs/bundled-daemon.md) — how the SDKs ship the `spendwall-daemon` binary, the resolution order, and what is still deferred.
- **Contributing:** see [CONTRIBUTING.md](CONTRIBUTING.md) · **Security:** [SECURITY.md](SECURITY.md) · **Changelog:** [CHANGELOG.md](CHANGELOG.md)
- **Full design spec:** [docs/superpowers/specs/2026-04-30-spendwall-design.md](docs/superpowers/specs/2026-04-30-spendwall-design.md) — the complete architecture (internal design doc).

## License

Apache-2.0
