"""Local-IPC transport selection: Unix domain socket (POSIX) vs named pipe
(Windows).

Both backends yield a ``requests.Session`` whose adapter speaks HTTP over the
local endpoint, so the rest of the SDK uses ordinary requests semantics
(``.get``/``.post``, ``Response``, ``RequestException``) regardless of platform.

POSIX  : ``requests_unixsocket`` over ``http+unix://<percent-encoded-socket>``.
Windows: ``spendwall._winpipe`` over ``http+pipe://<percent-encoded-pipe>``.
"""

from __future__ import annotations

import sys
from urllib.parse import quote

import requests


def make_session() -> requests.Session:
    """Return a Session wired to this platform's local-IPC transport."""
    if sys.platform == "win32":
        from spendwall._winpipe import NamedPipeSession

        return NamedPipeSession()
    # Imported lazily so Windows installs never need requests_unixsocket.
    import requests_unixsocket

    return requests_unixsocket.Session()


def make_base(socket_path: str) -> str:
    """Build the base URL for ``socket_path``. The local endpoint is carried in
    the URL authority (percent-encoded) so the adapter can recover it."""
    scheme = "http+pipe" if sys.platform == "win32" else "http+unix"
    return f"{scheme}://{quote(socket_path, safe='')}"
