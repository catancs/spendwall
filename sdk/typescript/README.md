# @spendwall/client

TypeScript SDK for [Spendwall](https://github.com/spendwall/spendwall) — a local-first
agent spend firewall. Wraps the OpenAI and Anthropic SDKs to enforce policy
checks against a local `spendwalld` daemon over a Unix domain socket.

## Install

```bash
npm install @spendwall/client
```

`openai` and `@anthropic-ai/sdk` are optional peer dependencies — install them only if
you intend to use the matching wrapper.

## Quick start

```ts
import OpenAI from "openai";
import { SpendwallClient } from "@spendwall/client";
import { createSpendwallOpenAI } from "@spendwall/client/openai";

// Zero config: socket and token are auto-discovered from ~/.spendwall
// (override with SPENDWALL_DIR / SPENDWALL_SOCKET / SPENDWALL_TOKEN).
const sw = new SpendwallClient();
const openai = createSpendwallOpenAI(new OpenAI(), {
  swClient: sw,
  agentId: "my-agent",
});

const out = await openai.chat.completions.create({
  model: "gpt-6.3-astra",
  messages: [{ role: "user", content: "hi" }],
});
```

## Daemon lifecycle

Zero-install by default: the client lazily auto-spawns the daemon on the first
call if none is running, and the daemon self-initializes its data dir — nothing
to set up.

```ts
import { SpendwallClient, ensureDaemon } from "@spendwall/client";

// Just use it — the daemon is spawned + self-initialized on the first call.
const client = new SpendwallClient();

// Or manage it explicitly: reuse a healthy daemon, or spawn one (binary via
// SPENDWALL_DAEMON_BIN, the bundled @spendwall/daemon-* package, or PATH).
await ensureDaemon();
```

Opt out of auto-spawn with `SPENDWALL_AUTOSPAWN=0` (or `new SpendwallClient({ autoSpawn: false })`).
With it disabled, a down daemon fails open in `observe`/`advisory` modes and
raises `DaemonNotRunningError` in `enforce` mode.

`~/.spendwall/auth.toml` is machine-managed — the daemon self-generates its
bearer token on first run; don't edit it.

### Compatibility window

The SDK checks the daemon's version from `/v1/about` on first use and refuses a
daemon whose SemVer **major** is more than 2 away from the SDK's (in either
direction) — raising `SpendwallVersionMismatch`, which fail-open clients
(`observe`/`advisory`) swallow and `enforce` surfaces. If the daemon advertises a
deprecation notice, the SDK emits a non-fatal warning. (Pre-1.0 every version is
major 0, so the window is always satisfied today.)

## Modes

- `observe` (default): record-only.
- `advisory`: query policy but never block.
- `enforce`: block calls that exceed caps; throws `BlockedError`.

Precedence: per-call > configured at wrap > `SPENDWALL_MODE` env var > `observe`.
