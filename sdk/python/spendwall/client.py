"""UDS HTTP client for spendwalld."""

from __future__ import annotations

import threading
import warnings
from typing import Any, Optional
from urllib.parse import quote

import requests
import requests_unixsocket

from spendwall.discovery import (
    env_auto_spawn,
    resolve_socket_path,
    resolve_token,
    warn_no_token_once,
)
from spendwall.errors import (
    ApprovalRequiredError,
    BlockedError,
    DaemonNotRunningError,
    SpendwallError,
)


class SpendwallClient:
    """Talks to the spendwall daemon over its UDS HTTP API.

    Zero-config: the socket and bearer token are auto-discovered (env vars,
    then ``~/.spendwall/auth.toml``). Auto-spawn is on by default (opt out with
    ``auto_spawn=False`` or ``SPENDWALL_AUTOSPAWN=0``): a missing daemon is
    spawned lazily on the first connection failure — once per client instance.

    Fail-open: when ``fail_open=True`` and the socket is unreachable,
    ``observe()`` is silently dropped and ``policy_check()`` returns a
    synthetic "allowed" decision. Default is ``fail_open=True`` because a
    spending firewall MUST NOT bring down user agents when the daemon is down.
    """

    def __init__(
        self,
        socket_path: Optional[str] = None,
        bearer: Optional[str] = None,
        timeout_seconds: float = 2.0,
        fail_open: bool = True,
        auto_spawn: Optional[bool] = None,
    ):
        self.socket_path = socket_path or resolve_socket_path()
        self.bearer = bearer or resolve_token()
        if self.bearer is None:
            warn_no_token_once()
        self.timeout_seconds = timeout_seconds
        self.fail_open = fail_open
        self.auto_spawn = env_auto_spawn() if auto_spawn is None else auto_spawn
        self._ensure_attempted = False
        self._ensure_lock = threading.Lock()
        self._warned_daemon_down = False
        self._session = requests_unixsocket.Session()
        self._base = f"http+unix://{quote(self.socket_path, safe='')}"

    def _headers(self) -> dict[str, str]:
        h = {"content-type": "application/json"}
        if self.bearer:
            h["authorization"] = f"Bearer {self.bearer}"
        return h

    def _note_daemon_down(self) -> None:
        """Warn once per client instance when failing open on a down daemon."""
        if self._warned_daemon_down:
            return
        self._warned_daemon_down = True
        warnings.warn(
            "Spendwall daemon unreachable; failing open — run `spendwall start` "
            "(auto-spawn is on by default; set SPENDWALL_AUTOSPAWN=0 to disable)",
            RuntimeWarning,
            stacklevel=4,
        )

    def _post(self, path: str, body: dict[str, Any]) -> requests.Response:
        """POST with lazy esbuild-style auto-spawn: one ensure attempt per
        client instance, triggered by the first connection failure."""
        kwargs: dict[str, Any] = {
            "json": body,
            "headers": self._headers(),
            "timeout": self.timeout_seconds,
        }
        try:
            return self._session.post(f"{self._base}{path}", **kwargs)
        except requests.exceptions.ConnectionError:
            if not self.auto_spawn:
                raise
            # One ensure per client instance. Concurrent losers block on the
            # lock until the winner's ensure finishes, then retry the POST.
            with self._ensure_lock:
                if not self._ensure_attempted:
                    self._ensure_attempted = True
                    from spendwall.lifecycle import ensure_daemon

                    ensure_daemon(auto_spawn=True, socket_path=self.socket_path)
            # The daemon may have just self-generated its bearer; pick it up and
            # rebuild headers so the retry authenticates (kwargs["headers"] was
            # built with the then-None bearer).
            if self.bearer is None:
                self.bearer = resolve_token()
            kwargs["headers"] = self._headers()
            return self._session.post(f"{self._base}{path}", **kwargs)

    def policy_check(
        self,
        *,
        agent_id: str,
        provider: str,
        model: str,
        estimated_cost_cents: int,
        tags: Optional[dict[str, str]] = None,
    ) -> dict[str, Any]:
        """Ask the daemon whether a call should proceed; return the decision dict.

        The returned dict may include an ``"anomaly"`` key on an allowed decision::

            {"kind": "cost_outlier", "z_score": float, "observed_cents": int}

        It is advisory — the call was allowed. Absent when no anomaly was detected.
        """
        body = {
            "agent_id": agent_id,
            "provider": provider,
            "model": model,
            "estimated_cost_cents": estimated_cost_cents,
            "tags": tags or {},
        }
        try:
            r = self._post("/v1/policy/check", body)
            r.raise_for_status()
            return r.json()
        except requests.exceptions.ConnectionError as e:
            if self.fail_open:
                self._note_daemon_down()
                return {"decision": "allowed", "alert_caps": []}
            raise DaemonNotRunningError() from e
        except SpendwallError:
            # Auto-spawn failures (DaemonSpawnError, SpendwallVersionMismatch)
            # surface here via _post; fail-open MUST swallow them too — a
            # broken spawn path must never bring down a user agent.
            if self.fail_open:
                self._note_daemon_down()
                return {"decision": "allowed", "alert_caps": []}
            raise
        except (requests.RequestException, ValueError):
            if self.fail_open:
                return {"decision": "allowed", "alert_caps": []}
            raise

    def policy_check_strict(self, **kwargs: Any) -> dict[str, Any]:
        """Like ``policy_check`` but raises ``BlockedError`` /
        ``ApprovalRequiredError`` on non-allowed decisions."""
        d = self.policy_check(**kwargs)
        if d.get("decision") == "blocked":
            raise BlockedError(
                cap_id=d.get("cap_id", "?"),
                projected_cents=d.get("projected_cents", 0),
                limit_cents=d.get("limit_cents", 0),
            )
        if d.get("decision") == "approval_required":
            raise ApprovalRequiredError(approval_caps=d.get("approval_caps", []))
        return d

    def observe(self, event: dict[str, Any]) -> None:
        try:
            self._post("/v1/spend/observe", event)
        except requests.exceptions.ConnectionError as e:
            if self.fail_open:
                self._note_daemon_down()
                return
            raise DaemonNotRunningError() from e
        except SpendwallError:
            # Auto-spawn failures (see policy_check): fail-open drops the event.
            if self.fail_open:
                self._note_daemon_down()
                return
            raise
        except requests.RequestException:
            if not self.fail_open:
                raise
            # Fail-open: drop on the floor.

    def about(self) -> dict[str, Any]:
        r = self._session.get(
            f"{self._base}/v1/about",
            timeout=self.timeout_seconds,
        )
        r.raise_for_status()
        return r.json()
