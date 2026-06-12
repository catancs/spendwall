# Spendwall Quickstart

One daemon, every agent: caps, audit, and human-in-the-loop approvals for all
your AI spend — local-first. Pick the integration path that matches your stack;
they all share the same daemon, panel, and ledger.

## 0. Init & start

```bash
cargo build --release   # local build; binaries land in target/release
export PATH="$PWD/target/release:$PATH"

spendwall init     # writes ~/.spendwall/{config,caps,auth,...}.toml
spendwall start    # starts the daemon (no-op if already running)
spendwall panel    # opens http://127.0.0.1:4747
```

Everything below is zero-config: socket and token are auto-discovered from
`~/.spendwall` (override with `SPENDWALL_DIR` / `SPENDWALL_SOCKET` /
`SPENDWALL_TOKEN`). `auth.toml` is machine-managed — don't edit it.

## 1. Proxy — any Anthropic client, no code changes

Point the client at the local proxy; Spendwall meters and enforces, then
forwards upstream:

```bash
export ANTHROPIC_BASE_URL=http://127.0.0.1:4748
# then run your agent / Claude Code / SDK as usual
```

Open the panel — every request shows up in the ledger.

## 2. TypeScript SDK

```bash
npm install @spendwall/client
# local checkout: build first, then install the folder
#   npm --prefix sdk/typescript install && npm --prefix sdk/typescript run build
#   npm install ./sdk/typescript
```

```ts
import { SpendwallClient } from "@spendwall/client";

const client = new SpendwallClient(); // finds socket + token itself

// Optional: let the SDK manage the daemon too (opt-in)
// const client = new SpendwallClient({ autoSpawn: true });

const decision = await client.policyCheck({
  agentId: "my-agent",
  provider: "openai",
  model: "gpt-4o",
  estimatedCostCents: 12,
});
```

See `sdk/typescript/README.md` for the OpenAI/Anthropic wrappers and modes
(`observe` / `advisory` / `enforce`); LangChain and Vercel AI adapters also
ship as `@spendwall/client/langchain` and `@spendwall/client/vercel`.

## 3. Python SDK

```bash
pip install spendwall   # (local checkout: pip install -e sdk/python)
```

```python
from spendwall import SpendwallClient

client = SpendwallClient()  # finds socket + token itself

decision = client.policy_check(
    agent_id="my-agent", provider="openai", model="gpt-4o",
    estimated_cost_cents=12,
)
```

See `sdk/python/README.md` for wrappers and `ensure_daemon(auto_spawn=True)`.

## 4. MCP — Claude Desktop / Claude Code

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
