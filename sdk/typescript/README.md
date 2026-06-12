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
  model: "gpt-4o",
  messages: [{ role: "user", content: "hi" }],
});
```

## Daemon lifecycle

The client can manage the daemon for you:

```ts
import { ensureDaemon } from "@spendwall/client";

// Reuse a healthy daemon, or spawn one (finds the binary via
// SPENDWALL_DAEMON_BIN or PATH) and wait for it to become healthy.
await ensureDaemon({ autoSpawn: true });

// Or lazily: spawn on the first connection failure.
const client = new SpendwallClient({ autoSpawn: true }); // or SPENDWALL_AUTOSPAWN=1
```

Without `autoSpawn`, a down daemon fails open in `observe`/`advisory` modes and
raises `DaemonNotRunningError` ("run `spendwall start`") in `enforce` mode.

`~/.spendwall/auth.toml` is machine-managed by `spendwall init` — don't edit it.

## Modes

- `observe` (default): record-only.
- `advisory`: query policy but never block.
- `enforce`: block calls that exceed caps; throws `BlockedError`.

Precedence: per-call > configured at wrap > `SPENDWALL_MODE` env var > `observe`.
