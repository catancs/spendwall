# Spendwall Quickstart

One daemon, every agent: caps, audit, and human-in-the-loop approvals for all
your AI spend — local-first. The panel is a full control plane (caps, kill
switch, usage investigation, alerts/labels), not a view-only dashboard. Pick the
integration path that matches your stack; they all share the same daemon, panel,
and ledger.

## See it instantly (no setup)

Want to see what the dashboard looks like before wiring anything up? One command
seeds a realistic scenario (24h of spend across several agents/apps, a couple of
blocked spends, a pending approval, and anomaly detections) into a throwaway dir
and opens the panel — no API keys, no upstream calls:

```bash
npm --prefix ui ci && npm --prefix ui run build   # panel bundle (Node 18+)
cargo build --release && export PATH="$PWD/target/release:$PATH"
spendwall demo        # seeds ~/.spendwall-demo and opens http://127.0.0.1:4747
```

Re-running resets the scenario. Stop it with `spendwall stop --dir ~/.spendwall-demo`.

### Set caps (limits & blocks)

Caps live in `caps.toml` and the daemon hot-reloads on save. Manage them from the
panel's **Caps** card, the CLI, or by editing the file directly — all three write
the same source of truth:

```bash
spendwall caps --dir ~/.spendwall add \
  --id daily-anthropic --period 1d --limit-cents 5000 --action block --provider anthropic
spendwall caps --dir ~/.spendwall list
spendwall caps --dir ~/.spendwall rm daily-anthropic
```

`--action` is `alert`, `block`, or `require_approval`; scope is optional
(`--provider/--agent/--model/--app`) — omit it for an org-wide cap.

### Alert channels (Slack & email)

Wire up where cap alerts and anomaly notices go from the panel's **Settings**
card: a **Slack** webhook URL and/or **email** (SMTP host/port/from/to, with
auth). Hit **Send test alert** to confirm delivery before you rely on it — a bad
URL surfaces a clear failure instead of going silent. Secrets (the Slack webhook
and the SMTP password) are never shown back; the panel displays `set` / `not
set`, and you leave a secret blank to keep the existing one.

These settings live in the `[alerts]` block of `config.toml`. The panel writes
it via `PUT /api/config/alerts`, but the file stays hand-editable and the panel
write is format-preserving (your comments survive). The daemon's `ConfigWatcher`
**hot-reloads `config.toml`**, so edits — from the panel or by hand — take effect
without a restart.

### App labels (friendly names for execs)

Map an exec-path substring to a display label so spend is attributed to a
readable name instead of a raw binary path. Edit these from the panel's
**Settings** card (backed by `PUT /api/labels`) or by hand.

Labels live in `labels.toml`, which is **not** watched — unlike `config.toml`,
changes (panel or hand-edit) take effect on the **next daemon restart**, not
live. The panel write is format-preserving, and the file stays hand-editable.

## 0. Start

**On "zero-install":** the published SDK packages (npm `@spendwall/client`, PyPI
`spendwall`) bundle the daemon, so paths 2 and 3 will need no setup step — install
the package, make a call, done; the SDK auto-spawns the bundled daemon, which
self-initializes its own `auth.toml`. **Those registry packages are not published
yet** (they land with the first release). **From a source checkout today the SDKs
do not ship a daemon binary**, so build it first and put it on `PATH` (below) — the
SDK then finds and auto-spawns that binary.

For the proxy and MCP paths (and to use the `spendwall` CLI), build the binaries
and put them on `PATH`:

```bash
npm --prefix ui ci && npm --prefix ui run build   # panel bundle, required by release builds
cargo build --release   # local build; binaries land in target/release
export PATH="$PWD/target/release:$PATH"

spendwall start    # starts the daemon (no-op if already running; self-inits auth.toml)
spendwall panel    # opens http://127.0.0.1:4747
```

Everything below is zero-config: socket and token are auto-discovered from
`~/.spendwall` (override with `SPENDWALL_DIR` / `SPENDWALL_SOCKET` /
`SPENDWALL_TOKEN`). `auth.toml` is machine-managed — don't edit it. The daemon
self-initializes it on first run: a fresh random `swk_` bearer in a mode-0600
file, so the UDS stays authenticated; a pre-existing bearer is left untouched.

## 1. Proxy — any Anthropic client, no code changes

Point the client at the local proxy; Spendwall meters and enforces, then
forwards upstream:

```bash
export ANTHROPIC_BASE_URL=http://127.0.0.1:4748
# OpenAI clients — note the /v1 suffix (OpenAI SDKs append it; Anthropic SDKs don't):
export OPENAI_BASE_URL=http://127.0.0.1:4748/v1
# then run your agent / Claude Code / SDK as usual
```

Open the panel — every request shows up in the ledger.

## 2. TypeScript SDK

```bash
# npm @spendwall/client is not on 0.1.0 yet (publish pending). From a source checkout:
npm --prefix sdk/typescript install && npm --prefix sdk/typescript run build
npm install ./sdk/typescript
# Once the 0.1.0 npm publish lands, this is all you'll need:
#   npm install @spendwall/client
```

```ts
import { SpendwallClient } from "@spendwall/client";

// Finds the socket + token itself, and auto-spawns the bundled daemon on the
// first call if none is running (the daemon self-inits its own auth.toml).
const client = new SpendwallClient();

// Opt out of auto-spawn: SPENDWALL_AUTOSPAWN=0 in the env, or
// const client = new SpendwallClient({ autoSpawn: false });

const decision = await client.policyCheck({
  agentId: "my-agent",
  provider: "openai",
  model: "gpt-6.3-astra",
  estimatedCostCents: 12,
});
```

See `sdk/typescript/README.md` for the OpenAI/Anthropic wrappers and modes
(`observe` / `advisory` / `enforce`); LangChain and Vercel AI adapters also
ship as `@spendwall/client/langchain` and `@spendwall/client/vercel`.

## 3. Python SDK

```bash
# Live on PyPI (v0.1.0):
pip install spendwall
# Zero-install bundled daemon ships in the Linux x86-64 wheel; on macOS/arm the
# daemon falls back to PATH (cargo build --release, Homebrew, or a release binary)
# until per-platform wheels land. Dev install from a checkout: pip install -e sdk/python
```

```python
from spendwall import SpendwallClient

# Finds the socket + token itself, and auto-spawns the bundled daemon on the
# first call if none is running (the daemon self-inits its own auth.toml).
client = SpendwallClient()

# Opt out of auto-spawn: SPENDWALL_AUTOSPAWN=0 in the env, or auto_spawn=False.

decision = client.policy_check(
    agent_id="my-agent", provider="openai", model="gpt-6.3-astra",
    estimated_cost_cents=12,
)
```

See `sdk/python/README.md` for wrappers and the `ensure_daemon` controls.

## 4. MCP — Claude Desktop / Claude Code

> **Prerequisite:** unlike the SDKs, the MCP server does **not** auto-spawn the
> daemon. Run `spendwall init && spendwall start` once first, so the socket and
> token exist in `~/.spendwall`.

With a default install, the MCP server needs **no env entries** — it discovers
the socket and token from `~/.spendwall`:

```json
{
  "mcpServers": {
    "spendwall": {
      "command": "/path/to/target/release/spendwall-mcp",
      "env": { "SPENDWALL_AGENT": "claude-desktop" }
    }
  }
}
```

Tools exposed: `get_remaining_budget`, `estimate_cost`, and
`request_preapproval` (blocks until a human approves/denies in the panel).

## See it

```bash
spendwall panel        # live ledger + pending approvals
spendwall ls --by app  # spend by application
spendwall doctor       # health + config sanity
```
