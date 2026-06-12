# spendwall (Python)

## Quick start

```python
from spendwall import SpendwallClient

# Zero config: socket and token are auto-discovered from ~/.spendwall
# (override with SPENDWALL_DIR / SPENDWALL_SOCKET / SPENDWALL_TOKEN).
client = SpendwallClient()
```

## Daemon lifecycle

```python
from spendwall import ensure_daemon, SpendwallClient

# Reuse a healthy daemon, or spawn one (binary via SPENDWALL_DAEMON_BIN or PATH).
ensure_daemon(auto_spawn=True)

# Or lazily: spawn on the first connection failure.
client = SpendwallClient(auto_spawn=True)  # or SPENDWALL_AUTOSPAWN=1
```

Without auto-spawn, a down daemon fails open in observe/advisory modes and
raises `DaemonNotRunningError` ("run `spendwall start`") in enforce mode.

`~/.spendwall/auth.toml` is machine-managed by `spendwall init` — don't edit it.

## Provider wrappers

```python
import openai
import spendwall.openai as sw

client = openai.OpenAI(api_key="sk-...")
client = sw.wrap(client, mode="enforce")

# Now every client.chat.completions.create(...) is observed by spendwalld.
```
