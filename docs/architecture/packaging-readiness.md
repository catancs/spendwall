# Packaging & Distribution Readiness — architecture guardrails

| Field | Value |
|---|---|
| Status | Guardrail / ADR (active constraint on all ongoing work) |
| Date | 2026-06-12 |
| Applies to | every M2+ sub-project until packaging is wrapped up |

## The wrap-up target (deferred, NOT built now)

Spendwall should eventually install **as easily as an npm package** —
`npm install @spendwall/client` / `pip install spendwall` — with the daemon
**bundled and auto-managed** (the *esbuild* model: the package ships a
platform-specific native binary; the client lazily detects/spawns and owns a
single shared daemon, so the developer never runs a separate install/start
step).

We are **not** building publishing now (it requires pushing + running the
release pipeline, and this is a local-only project). This document records the
**invariants** ongoing development must preserve so that wrapping it up later is
a *drop-in*, not a refactor.

## Why the daemon stays (do not "fix" this by removing it)

The daemon is **shared across all of a user's agents** (Claude Code via the
proxy, custom Python/TS agents via the SDK, MCP agents) → **one panel, one
ledger, one set of caps**. That panel is now a **full control plane** (caps,
kill switch, usage investigation, alerts/labels), not a view-only dashboard, so
"one panel" also means one place to operate the daemon — another reason the
daemon stays. A pure in-process embed (napi-rs / PyO3) would be more "npm-pure"
but throws away the unified cross-agent observability that is the product's
whole point. So the packaging answer is **"hide the daemon," not "remove it."**

## Invariants every future sub-project MUST preserve

1. **Headless, non-interactive bootstrap.** `spendwall init` and daemon startup
   must be fully scriptable — **never put a REQUIRED interactive prompt on the
   daemon/init critical path.** A future SDK auto-spawn cannot answer prompts.
   (Today: `init` is scriptable; the supervisor-install prompt is skippable.)
2. **Singleton + attach semantics.** A second daemon start must detect the
   running one (PID file `~/.spendwall/spendwall.pid`) and **attach / no-op**,
   never duplicate. SDK auto-spawn relies on "spawning is safe if one is already
   up."
3. **Stable, programmatic discovery.** Socket + token + data dir discoverable by
   convention (`~/.spendwall/{spendwall.sock,auth.toml}`) and overridable by env
   (`SPENDWALL_DIR`, `SPENDWALL_SOCKET`, `SPENDWALL_TOKEN`). SDKs must
   auto-discover **both** the socket **and** the token (auto-reading the default
   bearer from `auth.toml` is the current gap — closing it is foundation work).
4. **Stable health + version probe.** Keep `spendwall doctor --health` and
   `GET /v1/about` (version + supported api versions) stable — the SDK uses them
   to detect a healthy daemon and check compatibility before reusing or spawning.
5. **Path-versioned UDS API + compatibility window.** `/v1/...` stays stable;
   honor the 2-major-version SDK↔daemon window so an npm-installed SDK can manage
   a daemon it didn't ship with. *(Enforced: both SDKs reject a daemon whose
   SemVer major is >2 from the SDK's via `/v1/about`, and surface the daemon's
   `deprecation` notice — `sdk/*/…/version.*`. Inert while both sides are 0.x;
   begins enforcing at 1.0.)*
6. **Cross-platform, prebuilt-binary-friendly daemon.** Keep the daemon a single
   statically-linkable binary (the distroless build already proves this) and
   `cargo-dist`-friendly. Avoid dependencies that break cross-compilation or
   per-platform prebuilds.

## Deferred to "wrap-up" (do NOT need now)

- Running the release pipeline (`release.yml` / cargo-dist) to publish signed,
  per-platform daemon binaries.
- Publishing `@spendwall/client` (npm) + `spendwall` (PyPI) with per-platform
  binary `optionalDependencies` / wheels.
- The SDK daemon-lifecycle layer (detect → spawn → health → reuse) — **note:**
  this is buildable and testable locally via `npm pack` / editable installs
  *before* any publish.

## Reviewer checklist

When reviewing any sub-project, ask: does this change add an **interactive-only
step**, a **non-discoverable path**, a **non-cross-compilable dependency**, or a
**breaking UDS API change**? If so, it has foreclosed the packaging door — flag
it and find another way.
