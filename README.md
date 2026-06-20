# Spendwall

Local-first agent spending firewall and observability tool.

See `docs/superpowers/specs/2026-04-30-spendwall-design.md` for the full design.

## Status

M1–M5 shipped, plus Tier 2 (RBAC, multi-tenant teams, OIDC SSO) and Tier 3
(multi-provider gateway) — including virtual keys, spend forecasting, RPM/TPM
rate limiting, and OpenTelemetry metrics. See `docs/superpowers/plans/`.

## Quickstart

New here? **[docs/quickstart.md](docs/quickstart.md)** gets any agent —
proxy, TypeScript/Python SDK, or MCP — metered in under five minutes.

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

## Build

```
cargo build --release
```

## Deploy

- **Docker Compose:** see [docs/deploy/docker.md](docs/deploy/docker.md)
- **Kubernetes (Helm):** see [docs/deploy/kubernetes.md](docs/deploy/kubernetes.md)

## Docs

- **Spend-anomaly detection:** see [docs/anomaly-detection.md](docs/anomaly-detection.md) — advisory cost-outlier and daily-spend spike detection, config knobs, and known limitations.
- **Bundled daemon binary:** see [docs/bundled-daemon.md](docs/bundled-daemon.md) — how the SDKs ship the `spendwall-daemon` binary, the resolution order, and what is still deferred.

## License

Apache-2.0
