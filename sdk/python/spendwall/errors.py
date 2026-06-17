"""Spendwall SDK exceptions."""

from __future__ import annotations


class SpendwallError(Exception):
    """Base for all spendwall-raised exceptions."""


class BlockedError(SpendwallError):
    """Raised in `enforce` mode when policy returned Blocked."""

    def __init__(self, cap_id: str, projected_cents: int, limit_cents: int):
        self.cap_id = cap_id
        self.projected_cents = projected_cents
        self.limit_cents = limit_cents
        super().__init__(
            f"Spendwall blocked by cap '{cap_id}': "
            f"projected {projected_cents}c > limit {limit_cents}c"
        )


class ApprovalRequiredError(SpendwallError):
    """Raised in `enforce` mode when policy returned ApprovalRequired and the
    approval was denied or timed out."""

    def __init__(self, approval_caps: list[str], reason: str = "denied"):
        self.approval_caps = approval_caps
        self.reason = reason
        super().__init__(
            f"Spendwall approval {reason} for caps={approval_caps}"
        )


class SpendwallVersionMismatch(SpendwallError):
    """Raised when the daemon's ``/v1/about`` does not advertise the API
    version this SDK speaks (v1). Surfaces from ``ensure_daemon``; clients
    constructed with ``fail_open=True`` swallow it like any daemon failure."""


class DaemonNotRunningError(SpendwallError):
    """No healthy daemon reachable and auto-spawn is not enabled."""

    def __init__(self) -> None:
        super().__init__(
            "Spendwall daemon not running and auto-spawn is disabled — run "
            "`spendwall start`, or re-enable auto-spawn (unset SPENDWALL_AUTOSPAWN)"
        )


class DaemonSpawnError(SpendwallError):
    """Auto-spawn could not produce a healthy daemon."""
