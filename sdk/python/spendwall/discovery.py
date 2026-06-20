"""Zero-config discovery of the daemon's socket and bearer token.

Resolution order (mirrors the TypeScript SDK and the daemon CLI):
  dir:    $SPENDWALL_DIR    → ~/.spendwall
  socket: $SPENDWALL_SOCKET → <dir>/spendwall.sock
  token:  $SPENDWALL_TOKEN  → first ``[bearer] tokens`` entry of <dir>/auth.toml

``auth.toml`` is machine-written by ``spendwall init`` with a fixed shape, so
``parse_bearer_token`` targets exactly that shape — not general TOML (the SDK
supports Python 3.10, which lacks ``tomllib``; deliberately dependency-free).
"""

from __future__ import annotations

import os
import re
import sys
import warnings
from typing import Optional

_TOKENS_RE = re.compile(r'^tokens\s*=\s*\[\s*"([^"]+)"')

# Windows local IPC endpoint (shared contract with the Rust daemon): the daemon
# listens on this named pipe instead of a Unix socket under $SPENDWALL_DIR.
WIN_PIPE_PATH = r"\\.\pipe\spendwall"


def resolve_dir() -> str:
    env = os.environ.get("SPENDWALL_DIR")
    if env:
        return env
    return os.path.expanduser("~/.spendwall")


def resolve_socket_path() -> str:
    env = os.environ.get("SPENDWALL_SOCKET")
    if env:
        return env
    # Windows: the daemon binds a named pipe, not a UDS under $SPENDWALL_DIR.
    if sys.platform == "win32":
        return WIN_PIPE_PATH
    return os.path.join(resolve_dir(), "spendwall.sock")


def parse_bearer_token(text: str) -> Optional[str]:
    """Targeted parser: first string in ``[bearer] tokens = [...]``, else None."""
    in_bearer = False
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            in_bearer = line == "[bearer]"
            continue
        if not in_bearer:
            continue
        m = _TOKENS_RE.match(line)
        if m:
            return m.group(1)
    return None


def read_auth_toml_token(path: str) -> Optional[str]:
    """Any I/O or parse failure resolves to None — a config file must never
    crash client construction."""
    try:
        with open(path, encoding="utf-8") as f:
            text = f.read()
    except OSError:
        return None
    return parse_bearer_token(text)


def resolve_token() -> Optional[str]:
    env = os.environ.get("SPENDWALL_TOKEN")
    if env:
        return env
    return read_auth_toml_token(os.path.join(resolve_dir(), "auth.toml"))


def env_auto_spawn() -> bool:
    """Default ON (zero-install). Opt out with SPENDWALL_AUTOSPAWN=0 | false."""
    return os.environ.get("SPENDWALL_AUTOSPAWN", "") not in ("0", "false")


_warned_no_token = False


def warn_no_token_once() -> None:
    """Emit the "no token" warning once per process. Debug aid; never raises."""
    global _warned_no_token
    if _warned_no_token:
        return
    _warned_no_token = True
    warnings.warn(
        "no Spendwall token found (set SPENDWALL_TOKEN or run `spendwall init`); "
        "calls will be unauthenticated",
        RuntimeWarning,
        stacklevel=3,
    )
