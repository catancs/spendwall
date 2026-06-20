"""Daemon lifecycle contract: detect → health → reuse-else-spawn.

Spawning is safe by construction: the daemon holds an exclusive flock on its
PID file and a second start exits 0 ("already running"), so N concurrent
``ensure_daemon`` calls yield exactly one daemon.
"""

from __future__ import annotations

import contextlib
import os
import shutil
import subprocess
import sys
import time
import warnings
from typing import Any, Optional

import requests

from spendwall._transport import make_base, make_session
from spendwall.discovery import (
    WIN_PIPE_PATH,
    env_auto_spawn,
    resolve_dir,
    resolve_socket_path,
)
from spendwall.errors import (
    DaemonNotRunningError,
    DaemonSpawnError,
    SpendwallVersionMismatch,
)
from spendwall.version import (
    COMPAT_WINDOW_MAJORS,
    is_within_compat_window,
    read_sdk_version,
)

_POLL_INTERVAL_SECONDS = 0.1
_PROBE_TIMEOUT_SECONDS = 1.0
DEFAULT_ENSURE_TIMEOUT_SECONDS = 5.0

# Spawned daemons outlive us (start_new_session=True); keep the Popen handles
# referenced so GC never warns about a discarded running subprocess.
_SPAWNED: list[subprocess.Popen] = []


def _probe(session: requests.Session, base: str, path: str) -> Optional[dict[str, Any]]:
    """One GET over the UDS; any failure resolves to None instead of raising."""
    try:
        r = session.get(f"{base}{path}", timeout=_PROBE_TIMEOUT_SECONDS)
        if r.status_code != 200:
            return None
        return r.json()
    except (requests.RequestException, ValueError):
        return None


def _deprecation_message(version: str, deprecation: Any) -> str:
    if isinstance(deprecation, dict) and "message" in deprecation:
        detail = str(deprecation["message"])
    else:
        detail = str(deprecation)
    return f"Spendwall daemon {version} reports a deprecation notice: {detail}"


def _check_about(session: requests.Session, base: str) -> str:
    """Verify /v1/about: v1 supported, within the compat window; surface
    deprecation. Returns the daemon version."""
    about = _probe(session, base, "/v1/about") or {}
    version = about.get("daemon_version", "unknown")
    supported = about.get("api_versions_supported")
    if supported is not None and "v1" not in supported:
        raise SpendwallVersionMismatch(
            f"Spendwall daemon version mismatch: daemon={version} client_expected=v1"
        )
    sdk_version = read_sdk_version()
    if sdk_version is not None and not is_within_compat_window(version, sdk_version):
        raise SpendwallVersionMismatch(
            f"Spendwall daemon version mismatch: daemon={version} "
            f"client={sdk_version} (outside {COMPAT_WINDOW_MAJORS}-major window)"
        )
    deprecation = about.get("deprecation")
    if deprecation is not None:
        warnings.warn(_deprecation_message(version, deprecation))
    return version


def resolve_bundled_binary(name: str, package_dir: Optional[str] = None) -> Optional[str]:
    """Resolve a binary ('spendwall-daemon' | 'spendwall') embedded in the wheel
    at ``spendwall/_bin/<name>``. Returns the absolute path if it exists and is
    executable, else None (e.g. an sdist install or a platform with no bundled
    wheel) — callers then fall through to $PATH. ``package_dir`` overrides the
    package root (tests only); production resolves relative to this module."""
    base = package_dir if package_dir is not None else os.path.dirname(__file__)
    if sys.platform == "win32":
        name = name + ".exe"
    candidate = os.path.join(base, "_bin", name)
    # X_OK is meaningless on Windows (no POSIX exec bit); existence is the check.
    if os.path.isfile(candidate) and (sys.platform == "win32" or os.access(candidate, os.X_OK)):
        return candidate
    return None


def find_daemon_binary() -> str:
    env = os.environ.get("SPENDWALL_DAEMON_BIN")
    if env:
        if not os.path.exists(env):
            raise DaemonSpawnError(f"SPENDWALL_DAEMON_BIN={env} does not exist")
        return env
    bundled = resolve_bundled_binary("spendwall-daemon")
    if bundled:
        return bundled
    # On Windows shutil.which resolves the .exe via PATHEXT, so no suffix here.
    found = shutil.which("spendwall-daemon")
    if found:
        return found
    raise DaemonSpawnError(
        "spendwall-daemon binary not found — set SPENDWALL_DAEMON_BIN, install the "
        "bundled spendwall wheel, or put spendwall-daemon on PATH"
    )


def ensure_daemon(
    auto_spawn: Optional[bool] = None,
    timeout_seconds: float = DEFAULT_ENSURE_TIMEOUT_SECONDS,
    socket_path: Optional[str] = None,
) -> dict[str, Any]:
    """Detect → health → reuse-else-spawn. Returns
    ``{"spawned": bool, "daemon_version": str}``."""
    sock = socket_path or resolve_socket_path()
    if auto_spawn is None:
        auto_spawn = env_auto_spawn()
    base = make_base(sock)

    with contextlib.closing(make_session()) as session:
        if _probe(session, base, "/v1/health") is not None:
            return {"spawned": False, "daemon_version": _check_about(session, base)}
        if not auto_spawn:
            raise DaemonNotRunningError()

        # Auto-spawn only works for the default socket: the daemon binds
        # $SPENDWALL_DIR/spendwall.sock and never reads SPENDWALL_SOCKET, so
        # spawning for a custom socket would start a daemon we then can't
        # reach. Mirrors the TypeScript SDK's guard.
        config_dir = resolve_dir()
        # The daemon binds the named pipe on Windows, a UDS under $SPENDWALL_DIR
        # elsewhere — match resolve_socket_path()'s default so the guard doesn't
        # reject an otherwise-spawnable default endpoint.
        if sys.platform == "win32":
            bound_socket = WIN_PIPE_PATH
        else:
            bound_socket = os.path.join(config_dir, "spendwall.sock")
        if sock != bound_socket:
            raise DaemonSpawnError(
                f"cannot auto-spawn for a custom socket path ({sock}) — the daemon "
                f"binds $SPENDWALL_DIR/spendwall.sock ({bound_socket}); unset "
                "SPENDWALL_SOCKET or align SPENDWALL_DIR"
            )

        binary = find_daemon_binary()
        os.makedirs(config_dir, exist_ok=True)
        log_path = os.path.join(config_dir, "daemon.log")
        if sys.platform == "win32":
            # Detach like POSIX setsid(): no console, isolated from our Ctrl+C/
            # Ctrl+Break process group. start_new_session is a no-op on Windows.
            detach_kwargs: dict[str, Any] = {
                "creationflags": subprocess.DETACHED_PROCESS
                | subprocess.CREATE_NEW_PROCESS_GROUP
            }
        else:
            detach_kwargs = {"start_new_session": True}
        with open(log_path, "ab") as log:
            proc = subprocess.Popen(
                [binary, "--config-dir", config_dir],
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                **detach_kwargs,
            )
        _SPAWNED.append(proc)

        deadline = time.monotonic() + timeout_seconds
        while time.monotonic() < deadline:
            if _probe(session, base, "/v1/health") is not None:
                return {"spawned": True, "daemon_version": _check_about(session, base)}
            time.sleep(_POLL_INTERVAL_SECONDS)
    raise DaemonSpawnError(
        f"spendwall-daemon did not become healthy within {timeout_seconds}s "
        f"— check {log_path}"
    )
