"""Spendwall — local-first agent spending firewall."""
__version__ = "0.0.2"

from spendwall.client import SpendwallClient  # noqa: F401
from spendwall.errors import (  # noqa: F401
    ApprovalRequiredError,
    BlockedError,
    DaemonNotRunningError,
    DaemonSpawnError,
    SpendwallError,
    SpendwallVersionMismatch,
)
from spendwall.lifecycle import ensure_daemon  # noqa: F401
from spendwall.modes import Mode  # noqa: F401
