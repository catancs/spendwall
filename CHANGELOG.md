# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project aims to
follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed
- **Bundled pricing** (snapshot ~2026-12) adds the Claude 5 family
  (`claude-fable-5`, `-5-1`, `-5-2`, `claude-mythos-5-2`, `claude-opus-5`,
  `-5-5`, `claude-sonnet-5`, `-5-5`, `claude-haiku-5-5`) and OpenAI's
  `gpt-6.2-astra` / `gpt-6.3-astra`. Existing rows and the 4.x family globs
  are unchanged.
- **Demo data** (`spendwall demo`, the README recording and screenshots) now
  uses current models (`claude-opus-5-5`, `gpt-6.3-astra`,
  `claude-sonnet-5-5`), with seeded token counts consistent with their prices.

### Fixed
- **Blank panel in release builds**: the v0.1.1 release binaries, npm/PyPI
  bundled daemons and Docker image embedded the panel's `index.html` without
  its JS/CSS bundle, so the panel loaded as a blank page. The release workflow
  and the `Dockerfile` now build the UI (Node 20, `npm ci`) before compiling,
  release-profile `cargo build`s fail with a clear message when the UI isn't
  built (debug builds warn), and CI asserts the embedded JS bundle is served.

## [0.1.1] - 2026-06-22

Completes the first public release — no product changes, release-plumbing fixes:

### Fixed
- **npm publishing** now works (`@spendwall/client` + the four `@spendwall/daemon-*`
  packages); the v0.1.0 publish failed on an expired token. Dropped `--provenance`
  (npm provenance requires a public repo; this one is private — re-add when public).
- **All-platform PyPI wheels**: platform wheels are now built natively then
  published from a single Linux job (the publish action is Linux-only, which
  failed the macOS/arm legs in v0.1.0).
- **SDK version**: the Python `__version__` and the client's daemon
  `optionalDependencies` now track the release version (v0.1.0 reported 0.0.9).

## [0.1.0] - 2026-06-21

Spendwall is a local-first spending firewall and observability layer for AI
agents: a transparent proxy that meters every request, records an audit trail,
and enforces spend limits.

### Added
- **Core firewall & metering** — transparent Anthropic / OpenAI proxy that meters
  every request (tokens + cost), records an audit trail, and enforces spend caps
  with `alert` / `block` / `require_approval` actions.
- **Control plane** — global kill switch, spend caps, usage labels, and alerts,
  managed from the web panel and the CLI.
- **Virtual keys** — scoped, revocable keys with per-key budgets.
- **Forecasting & anomaly detection** — spend forecasting plus advisory
  cost-outlier and daily-spend spike detection.
- **Analytics** — per-model / per-provider spend, calendar budgets, CSV export,
  Prometheus `/metrics`, TTFT / latency percentiles, and OpenTelemetry (OTLP)
  GenAI metric export.
- **Rate limiting** — per-key RPM / TPM limits.
- **Multi-user** — authentication, RBAC, multi-tenant teams (with team-aware cap
  enforcement), and OIDC SSO.
- **Multi-provider gateway** — same-format routing, load balancing, failover,
  active health checks, and response caching.
- **Distribution** — zero-install SDKs (TypeScript + Python) with a bundled
  daemon, an MCP server, and Docker Compose + Kubernetes (Helm) deployments.

### Experimental
- **Windows daemon support** — named-pipe IPC, Windows service (SCM) control, and
  current-user ACLs. Compiles under CI but is not yet runtime-verified and is not
  shipped as a release binary.

[Unreleased]: https://github.com/catancs/spendwall/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/catancs/spendwall/releases/tag/v0.1.0
