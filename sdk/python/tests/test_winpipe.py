"""End-to-end test of the Windows named-pipe transport, runnable on any OS.

pywin32 isn't available off-Windows, but ``_winpipe`` reaches it through a
single cached seam (``_winpipe._pywin``, via ``_w()``). We inject a faithful
fake (win32file, win32pipe, pywintypes) triple there, so the *entire* transport
runs here — request serialization, the http.client parse over the pipe handle,
response construction, error mapping, and the ERROR_PIPE_BUSY retry. The only
code this does NOT cover is the three literal pywin32 syscalls themselves
(CreateFile/ReadFile/WriteFile), which are thin documented wrappers.
"""

from __future__ import annotations

from urllib.parse import quote

import pytest
import requests

from spendwall import _winpipe

# Exactly what _transport.make_base() emits on win32; hardcoded so the test is
# platform-independent (make_base only chooses http+pipe when sys.platform==win32).
PIPE_BASE = "http+pipe://" + quote(r"\\.\pipe\spendwall", safe="")


# --- a faithful simulation of the pywin32 surface _winpipe touches ----------


class _FakeError(Exception):
    """Mirrors pywintypes.error: carries a .winerror like the real thing."""

    def __init__(self, winerror, funcname="", strerror=""):
        super().__init__(winerror, funcname, strerror)
        self.winerror = winerror
        self.funcname = funcname
        self.strerror = strerror


class _FakePywintypes:
    error = _FakeError


class _FakeHandle:
    def __init__(self, response: bytes):
        self.written = bytearray()
        self._resp = memoryview(response)
        self.closed = False

    def read(self, n: int) -> bytes:
        chunk = bytes(self._resp[:n])
        self._resp = self._resp[len(chunk):]
        return chunk


class _FakeWin32file:
    GENERIC_READ = 0x80000000
    GENERIC_WRITE = 0x40000000
    OPEN_EXISTING = 3

    def __init__(self, response: bytes, *, create_fail=None, busy_once=False):
        self._response = response
        self._create_fail = create_fail  # winerror to raise from CreateFile
        self._busy_once = busy_once
        self.create_calls = 0
        self.handles: list[_FakeHandle] = []

    def CreateFile(self, name, access, share, sa, disp, flags, templ):
        self.create_calls += 1
        if self._busy_once and self.create_calls == 1:
            raise _FakeError(231, "CreateFile")  # ERROR_PIPE_BUSY
        if self._create_fail is not None:
            raise _FakeError(self._create_fail, "CreateFile")
        h = _FakeHandle(self._response)
        self.handles.append(h)
        return h

    def WriteFile(self, handle, data):
        handle.written.extend(data)
        return (0, len(data))

    def ReadFile(self, handle, n):
        chunk = handle.read(n)
        if not chunk:
            raise _FakeError(109, "ReadFile")  # ERROR_BROKEN_PIPE → EOF
        return (0, chunk)

    def CloseHandle(self, handle):
        handle.closed = True


class _FakeWin32pipe:
    NMPWAIT_USE_DEFAULT_WAIT = 0

    def __init__(self):
        self.waits: list = []

    def WaitNamedPipe(self, name, ms):
        self.waits.append((name, ms))


def _http_response(status_line: str, body: bytes, *, headers=None) -> bytes:
    hdrs = {"Content-Type": "application/json", "Content-Length": str(len(body))}
    if headers:
        hdrs.update(headers)
    head = status_line + "\r\n" + "".join(f"{k}: {v}\r\n" for k, v in hdrs.items())
    return (head + "\r\n").encode("latin-1") + body


@pytest.fixture
def install(monkeypatch):
    """Install a fake pywin32 triple into _winpipe; auto-restored after the test."""

    def _do(**kw):
        fw = _FakeWin32file(**kw)
        fp = _FakeWin32pipe()
        monkeypatch.setattr(_winpipe, "_pywin", (fw, fp, _FakePywintypes))
        return fw, fp

    return _do


def test_get_round_trips_and_parses_json(install):
    body = b'{"daemon_version": "1.2.3"}'
    fw, _ = install(response=_http_response("HTTP/1.1 200 OK", body))
    sess = _winpipe.NamedPipeSession()

    r = sess.get(PIPE_BASE + "/v1/about")

    assert r.status_code == 200
    assert r.json() == {"daemon_version": "1.2.3"}
    # The request we actually wrote onto the pipe is well-formed HTTP/1.1.
    sent = bytes(fw.handles[0].written).decode("latin-1")
    assert sent.startswith("GET /v1/about HTTP/1.1\r\n")
    assert "Connection: close\r\n" in sent
    assert "Accept-Encoding: identity\r\n" in sent
    assert "Host: spendwall\r\n" in sent
    assert fw.handles[0].closed is True  # handle released in finally


def test_post_serializes_body_with_content_length(install):
    body = b'{"decision": "allowed"}'
    fw, _ = install(response=_http_response("HTTP/1.1 200 OK", body))
    sess = _winpipe.NamedPipeSession()

    r = sess.post(PIPE_BASE + "/v1/policy/check", json={"agent_id": "a", "cost": 5})

    assert r.json() == {"decision": "allowed"}
    sent = bytes(fw.handles[0].written).decode("latin-1")
    head, _, sent_body = sent.partition("\r\n\r\n")
    assert head.startswith("POST /v1/policy/check HTTP/1.1\r\n")
    assert f"Content-Length: {len(sent_body.encode('latin-1'))}\r\n" in head
    assert sent_body == '{"agent_id": "a", "cost": 5}'


def test_connect_failure_maps_to_connection_error(install):
    # ERROR_FILE_NOT_FOUND (2) = daemon down. Must surface as ConnectionError so
    # the SDK's auto-spawn path (except ConnectionError) triggers, not a raw
    # pywintypes.error.
    install(response=b"", create_fail=2)
    sess = _winpipe.NamedPipeSession()

    with pytest.raises(requests.exceptions.ConnectionError):
        sess.get(PIPE_BASE + "/v1/health")


def test_pipe_busy_waits_then_retries(install):
    body = b'{"ok": true}'
    fw, fp = install(response=_http_response("HTTP/1.1 200 OK", body), busy_once=True)
    sess = _winpipe.NamedPipeSession()

    r = sess.get(PIPE_BASE + "/v1/health")

    assert r.status_code == 200
    assert fw.create_calls == 2  # first BUSY, second succeeds
    assert len(fp.waits) == 1  # WaitNamedPipe was called between attempts


def test_non_200_status_is_preserved(install):
    body = b'{"error": "nope"}'
    install(response=_http_response("HTTP/1.1 403 Forbidden", body))
    sess = _winpipe.NamedPipeSession()

    r = sess.get(PIPE_BASE + "/v1/about")

    assert r.status_code == 403
    with pytest.raises(requests.exceptions.HTTPError):
        r.raise_for_status()
