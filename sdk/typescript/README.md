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

const sw = new SpendwallClient({ bearer: process.env.SPENDWALL_TOKEN });
const openai = createSpendwallOpenAI(new OpenAI(), {
  swClient: sw,
  agentId: "my-agent",
});

const out = await openai.chat.completions.create({
  model: "gpt-4o",
  messages: [{ role: "user", content: "hi" }],
});
```

## Modes

- `observe` (default): record-only.
- `advisory`: query policy but never block.
- `enforce`: block calls that exceed caps; throws `BlockedError`.

Precedence: per-call > configured at wrap > `SPENDWALL_MODE` env var > `observe`.
