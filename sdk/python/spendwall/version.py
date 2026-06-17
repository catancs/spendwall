"""SDK↔daemon compatibility math (pure) + SDK self-version source.

Compares the literal SemVer MAJOR of the daemon and the SDK and rejects when
they differ by more than the window. Pre-1.0 (both major 0) the window is always
satisfied — the mechanism is inert until 1.0 by design (packaging-readiness
invariant 5).
"""

from __future__ import annotations

import re
from importlib.metadata import PackageNotFoundError, version as _dist_version
from typing import Optional

# Max allowed |daemon.major - sdk.major|. Not env-configurable by design.
COMPAT_WINDOW_MAJORS = 2

_MAJOR_RE = re.compile(r"^\s*v?(\d+)")


def parse_major(version: str) -> Optional[int]:
    """Leading-integer major, tolerant of a leading ``v`` and pre-release/build
    suffixes. Returns None for unparseable input."""
    m = _MAJOR_RE.match(version or "")
    return int(m.group(1)) if m else None


def is_within_compat_window(daemon_version: str, sdk_version: str) -> bool:
    """True when the daemon is within COMPAT_WINDOW_MAJORS of the SDK. If either
    version is unparseable we cannot compare, so we return True (don't reject) —
    the ``api_versions_supported`` check remains the protocol guard."""
    d = parse_major(daemon_version)
    s = parse_major(sdk_version)
    if d is None or s is None:
        return True
    return abs(d - s) <= COMPAT_WINDOW_MAJORS


_cached_sdk_version: Optional[str] = None
_sdk_version_read = False


def read_sdk_version() -> Optional[str]:
    """This SDK's own semver from the installed dist metadata (authoritative —
    reflects pyproject, not the ``__init__.__version__`` literal). Cached; None
    when the package metadata is unavailable (e.g. an uninstalled source tree)."""
    global _cached_sdk_version, _sdk_version_read
    if _sdk_version_read:
        return _cached_sdk_version
    _sdk_version_read = True
    try:
        _cached_sdk_version = _dist_version("spendwall")
    except PackageNotFoundError:
        _cached_sdk_version = None
    return _cached_sdk_version
