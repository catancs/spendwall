"""Windows named-pipe HTTP transport for ``requests``.

``requests_unixsocket`` has no Windows support, so this module provides the
equivalent for the daemon's named pipe (``\\\\.\\pipe\\spendwall``): a
``requests`` adapter that opens the pipe with pywin32, writes a raw HTTP/1.1
request, and parses the reply with the stdlib ``http.client`` machinery into a
normal ``requests.Response``.

The pure request/response (de)serialization lives at module top and needs no
pywin32, so this module imports cleanly off-Windows (handy for tests). The
actual pipe I/O imports pywin32 lazily — it only ever runs on win32, where
pywin32 is a declared dependency.
"""

from __future__ import annotations

import http.client
import io
from typing import Any
from urllib.parse import unquote, urlsplit

import requests
import requests.adapters
import requests.models
import requests.structures
import requests.utils

# Win32 error codes we treat specially (avoids importing winerror up top).
_ERROR_PIPE_BUSY = 231
_ERROR_BROKEN_PIPE = 109
_ERROR_PIPE_NOT_CONNECTED = 233
_ERROR_HANDLE_EOF = 38
_EOF_ERRORS = (_ERROR_BROKEN_PIPE, _ERROR_PIPE_NOT_CONNECTED, _ERROR_HANDLE_EOF)


# --- pure (de)serialization — platform-independent, unit-testable anywhere ---


def _split_url(url: str) -> tuple[str, str]:
    """Recover (pipe_name, request_target) from an ``http+pipe://`` URL."""
    parts = urlsplit(url)
    pipe_name = unquote(parts.netloc)
    target = parts.path or "/"
    if parts.query:
        target += "?" + parts.query
    return pipe_name, target


def _serialize(request: requests.PreparedRequest, target: str) -> bytes:
    """Render a PreparedRequest as HTTP/1.1 wire bytes for one pipe round-trip.

    Transport-managed headers are overridden: ``Connection: close`` (one request
    per pipe connection), ``Accept-Encoding: identity`` (we don't decompress),
    and a clean ``Host`` (a pipe has no host; the daemon ignores it). Any
    ``Content-Length`` that requests computed for the body is preserved.
    """
    headers = {
        k: v
        for k, v in (request.headers or {}).items()
        if k.lower() not in ("host", "connection", "accept-encoding")
    }
    headers["Host"] = "spendwall"
    headers["Connection"] = "close"
    headers["Accept-Encoding"] = "identity"

    body = request.body
    if body is None:
        body = b""
    elif isinstance(body, str):
        body = body.encode("utf-8")

    lines = [f"{request.method} {target} HTTP/1.1"]
    lines += [f"{k}: {v}" for k, v in headers.items()]
    head = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1")
    return head + body


def _build_response(
    request: requests.PreparedRequest,
    status: int,
    reason: str,
    headers: list[tuple[str, str]],
    body: bytes,
) -> requests.Response:
    """Assemble a ``requests.Response`` from parsed reply parts."""
    resp = requests.models.Response()
    resp.status_code = status
    resp.reason = reason
    resp.headers = requests.structures.CaseInsensitiveDict(headers)
    resp._content = body
    resp.raw = io.BytesIO(body)
    resp.encoding = requests.utils.get_encoding_from_headers(resp.headers)
    resp.url = request.url
    resp.request = request
    return resp


# --- win32 pipe I/O — pywin32 imported lazily; only ever runs on Windows ---

_pywin: Any = None


def _w() -> Any:
    """Cached (win32file, win32pipe, pywintypes) tuple."""
    global _pywin
    if _pywin is None:
        import pywintypes
        import win32file
        import win32pipe

        _pywin = (win32file, win32pipe, pywintypes)
    return _pywin


def _connect_ms(timeout: Any) -> int:
    win32file, win32pipe, _ = _w()
    if timeout is None:
        return win32pipe.NMPWAIT_USE_DEFAULT_WAIT
    if isinstance(timeout, tuple):
        timeout = timeout[0]
    return max(1, int(float(timeout) * 1000))


def _open_pipe(pipe_name: str, timeout: Any):
    """Open the client end of ``pipe_name``; wait once if all instances busy."""
    win32file, win32pipe, pywintypes = _w()

    def create():
        return win32file.CreateFile(
            pipe_name,
            win32file.GENERIC_READ | win32file.GENERIC_WRITE,
            0,  # no sharing
            None,  # default security
            win32file.OPEN_EXISTING,
            0,  # default attributes; byte-mode read
            None,
        )

    try:
        return create()
    except pywintypes.error as e:
        if e.winerror != _ERROR_PIPE_BUSY:
            raise
    # All instances busy: wait (bounded) for one, then a single retry. A failure
    # here propagates as pywintypes.error → ConnectionError in send().
    win32pipe.WaitNamedPipe(pipe_name, _connect_ms(timeout))
    return create()


def _write_all(handle, data: bytes) -> None:
    win32file, _, _ = _w()
    mv = memoryview(data)
    while mv:
        _hr, written = win32file.WriteFile(handle, bytes(mv))
        mv = mv[written:]


class _PipeRawIO(io.RawIOBase):
    """Read side of the pipe as a RawIOBase, so http.client can buffer over it."""

    def __init__(self, handle):
        self._handle = handle

    def readable(self) -> bool:
        return True

    def readinto(self, b) -> int:
        win32file, _, pywintypes = _w()
        try:
            _hr, data = win32file.ReadFile(self._handle, len(b))
        except pywintypes.error as e:
            if e.winerror in _EOF_ERRORS:
                return 0  # server closed its end → EOF
            raise
        n = len(data)
        b[:n] = data
        return n


class _HandleSocket:
    """Minimal socket-like shim over a pipe handle for http.client.HTTPResponse."""

    def __init__(self, handle):
        self._handle = handle

    def makefile(self, mode: str = "rb", *args: Any, **kwargs: Any) -> io.BufferedReader:
        return io.BufferedReader(_PipeRawIO(self._handle))


class NamedPipeAdapter(requests.adapters.BaseAdapter):
    """A requests adapter that performs one HTTP round-trip over a named pipe."""

    def send(
        self,
        request: requests.PreparedRequest,
        stream: bool = False,
        timeout: Any = None,
        verify: Any = True,
        cert: Any = None,
        proxies: Any = None,
    ) -> requests.Response:
        _, _, pywintypes = _w()
        pipe_name, target = _split_url(request.url)
        try:
            handle = _open_pipe(pipe_name, timeout)
        except pywintypes.error as e:
            raise requests.exceptions.ConnectionError(
                f"cannot connect to named pipe {pipe_name}: {e}", request=request
            ) from e
        try:
            _write_all(handle, _serialize(request, target))
            resp = http.client.HTTPResponse(_HandleSocket(handle), method=request.method)
            resp.begin()
            body = resp.read()
            return _build_response(
                request, resp.status, resp.reason, resp.getheaders(), body
            )
        except (pywintypes.error, http.client.HTTPException, OSError) as e:
            raise requests.exceptions.ConnectionError(
                f"named pipe I/O error on {pipe_name}: {e}", request=request
            ) from e
        finally:
            win32file = _w()[0]
            win32file.CloseHandle(handle)

    def close(self) -> None:
        # Connections are opened and closed per request; nothing to release.
        pass


class NamedPipeSession(requests.Session):
    """requests.Session that routes ``http+pipe://`` URLs over a named pipe."""

    def __init__(self) -> None:
        super().__init__()
        self.mount("http+pipe://", NamedPipeAdapter())


def _self_check() -> None:
    """Exercise the platform-independent (de)serialization. Runs anywhere."""
    name, target = _split_url("http+pipe://%5C%5C.%5Cpipe%5Cspendwall/v1/health?x=1")
    assert name == r"\\.\pipe\spendwall", name
    assert target == "/v1/health?x=1", target

    req = requests.Request(
        "POST",
        "http+pipe://x/v1/policy/check",
        json={"a": 1},
        headers={"authorization": "Bearer t"},
    ).prepare()
    wire = _serialize(req, "/v1/policy/check")
    head, _, body = wire.partition(b"\r\n\r\n")
    text = head.decode("latin-1")
    assert text.startswith("POST /v1/policy/check HTTP/1.1\r\n"), text
    assert "Connection: close" in text
    assert "Accept-Encoding: identity" in text
    assert "Host: spendwall" in text
    assert "Content-Length: " in text  # requests computed it for the json body
    assert body == b'{"a": 1}', body

    resp = _build_response(
        req,
        200,
        "OK",
        [("Content-Type", "application/json")],
        b'{"decision": "allowed"}',
    )
    assert resp.status_code == 200
    assert resp.json() == {"decision": "allowed"}
    print("ok")


if __name__ == "__main__":
    _self_check()
