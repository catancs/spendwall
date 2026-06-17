"""Tests for SpendwallClient — uses a stub UDS HTTP server.

The socket path lives under ``/tmp`` rather than pytest's ``tmp_path`` because
macOS limits AF_UNIX paths to ~104 characters and ``tmp_path`` exceeds that.
"""

from __future__ import annotations

import os
import shutil
import socket
import tempfile
import threading
from contextlib import contextmanager
from typing import Iterator

import pytest

from spendwall.client import SpendwallClient
from spendwall.errors import (
    ApprovalRequiredError,
    BlockedError,
    DaemonNotRunningError,
)


@pytest.fixture
def short_tmp_path() -> Iterator[str]:
    """Return a short directory path safe for AF_UNIX sockets on macOS."""
    d = tempfile.mkdtemp(prefix="sw_", dir="/tmp")
    try:
        yield d
    finally:
        shutil.rmtree(d, ignore_errors=True)


@contextmanager
def fake_uds_server(socket_path: str, responses: list[tuple[int, bytes]]) -> Iterator[list[bytes]]:
    """Tiny HTTP/1.1 server bound to a UDS path. ``responses`` is a list of
    (status_code, body) tuples — popped one per accepted connection. Returns
    a mutable list of raw request payloads received, for assertions."""
    if os.path.exists(socket_path):
        os.unlink(socket_path)
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.bind(socket_path)
    sock.listen(8)
    received: list[bytes] = []
    stop_event = threading.Event()

    def serve() -> None:
        sock.settimeout(0.1)
        while not stop_event.is_set() and responses:
            try:
                conn, _ = sock.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            data = b""
            conn.settimeout(1.0)
            try:
                while b"\r\n\r\n" not in data:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    data += chunk
                hdr_end = data.find(b"\r\n\r\n") + 4
                hdrs = data[:hdr_end].decode(errors="ignore")
                body_len = 0
                for line in hdrs.split("\r\n"):
                    if line.lower().startswith("content-length:"):
                        body_len = int(line.split(":", 1)[1].strip())
                while len(data) - hdr_end < body_len:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    data += chunk
                received.append(data)
                if not responses:
                    conn.close()
                    continue
                status, body = responses.pop(0)
                reason = "OK" if status < 400 else "ERR"
                if status == 204:
                    conn.send(
                        f"HTTP/1.1 {status} No Content\r\n"
                        f"Content-Length: 0\r\n\r\n".encode()
                    )
                else:
                    conn.send(
                        f"HTTP/1.1 {status} {reason}\r\n"
                        f"Content-Length: {len(body)}\r\n"
                        f"Content-Type: application/json\r\n\r\n".encode()
                        + body
                    )
            finally:
                conn.close()

    t = threading.Thread(target=serve, daemon=True)
    t.start()
    try:
        yield received
    finally:
        stop_event.set()
        try:
            sock.close()
        except OSError:
            pass
        t.join(timeout=1.0)


def test_policy_check_returns_decision_dict(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = b'{"decision":"allowed","alert_caps":[]}'
    with fake_uds_server(sp, [(200, body)]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        d = c.policy_check(
            agent_id="a1", provider="openai", model="gpt-4o",
            estimated_cost_cents=1,
        )
        assert d["decision"] == "allowed"


def test_policy_check_surfaces_anomaly_when_present(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = (
        b'{"decision":"allowed","alert_caps":[],'
        b'"anomaly":{"kind":"cost_outlier","z_score":4.2,"observed_cents":1500}}'
    )
    with fake_uds_server(sp, [(200, body)]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        d = c.policy_check(
            agent_id="a1", provider="openai", model="gpt-4o",
            estimated_cost_cents=1,
        )
        assert d["decision"] == "allowed"
        assert d["anomaly"]["kind"] == "cost_outlier"
        assert d["anomaly"]["z_score"] == 4.2
        assert d["anomaly"]["observed_cents"] == 1500


def test_policy_check_omits_anomaly_when_absent(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = b'{"decision":"allowed","alert_caps":[]}'
    with fake_uds_server(sp, [(200, body)]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        d = c.policy_check(
            agent_id="a1", provider="openai", model="gpt-4o",
            estimated_cost_cents=1,
        )
        assert d["decision"] == "allowed"
        assert "anomaly" not in d
        assert d.get("anomaly") is None


def test_policy_check_strict_raises_blocked(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = (
        b'{"decision":"blocked","cap_id":"daily","projected_cents":100,'
        b'"limit_cents":50,"alert_caps":[]}'
    )
    with fake_uds_server(sp, [(200, body)]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        with pytest.raises(BlockedError) as exc_info:
            c.policy_check_strict(
                agent_id="a1", provider="openai", model="gpt-4o",
                estimated_cost_cents=1,
            )
        assert exc_info.value.cap_id == "daily"
        assert exc_info.value.projected_cents == 100
        assert exc_info.value.limit_cents == 50


def test_policy_check_strict_raises_approval_required(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = (
        b'{"decision":"approval_required","approval_caps":["cap-x"],'
        b'"alert_caps":[]}'
    )
    with fake_uds_server(sp, [(200, body)]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        with pytest.raises(ApprovalRequiredError) as exc_info:
            c.policy_check_strict(
                agent_id="a1", provider="openai", model="gpt-4o",
                estimated_cost_cents=1,
            )
        assert exc_info.value.approval_caps == ["cap-x"]


def test_observe_204_does_not_raise(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    with fake_uds_server(sp, [(204, b"")]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        c.observe({
            "agent_id": "a1", "provider": "openai", "model": "gpt-4o",
            "source": "sdk_python", "estimated_cost_cents": 1,
            "decision_str": "allowed", "outcome": "success",
        })


def test_observe_swallows_connection_error_when_fail_open(short_tmp_path):
    sp = os.path.join(short_tmp_path, "no.sock")
    # auto_spawn=False pins the down-daemon (no-spawn) intent now that
    # auto-spawn defaults ON.
    c = SpendwallClient(socket_path=sp, bearer="swk_test", fail_open=True, auto_spawn=False)
    # Should NOT raise.
    c.observe({
        "agent_id": "a1", "provider": "openai", "model": "gpt-4o",
        "source": "sdk_python", "estimated_cost_cents": 1,
        "decision_str": "allowed", "outcome": "success",
    })


def test_observe_raises_when_fail_open_disabled(short_tmp_path):
    sp = os.path.join(short_tmp_path, "no.sock")
    c = SpendwallClient(socket_path=sp, bearer="swk_test", fail_open=False, auto_spawn=False)
    with pytest.raises(DaemonNotRunningError):
        c.observe({"agent_id": "a1"})


def test_policy_check_fail_open_returns_allowed_when_daemon_down(short_tmp_path):
    sp = os.path.join(short_tmp_path, "no.sock")
    c = SpendwallClient(socket_path=sp, bearer="swk_test", fail_open=True, auto_spawn=False)
    d = c.policy_check(
        agent_id="a1", provider="openai", model="gpt-4o",
        estimated_cost_cents=1,
    )
    assert d["decision"] == "allowed"
    assert d["alert_caps"] == []


def test_policy_check_raises_when_fail_open_disabled(short_tmp_path):
    sp = os.path.join(short_tmp_path, "no.sock")
    c = SpendwallClient(socket_path=sp, bearer="swk_test", fail_open=False, auto_spawn=False)
    with pytest.raises(DaemonNotRunningError):
        c.policy_check(
            agent_id="a1", provider="openai", model="gpt-4o",
            estimated_cost_cents=1,
        )


def test_bearer_token_sent_on_every_request(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    with fake_uds_server(sp, [
        (200, b'{"decision":"allowed","alert_caps":[]}'),
        (204, b""),
    ]) as received:
        c = SpendwallClient(socket_path=sp, bearer="swk_my_token_xyz")
        c.policy_check(
            agent_id="a1", provider="openai", model="gpt-4o",
            estimated_cost_cents=1,
        )
        c.observe({"agent_id": "a1", "outcome": "success"})

    # Both requests should have the bearer header.
    assert len(received) == 2
    for req in received:
        lower = req.lower()
        assert b"authorization: bearer swk_my_token_xyz" in lower


def test_rereads_bearer_after_auto_spawn(short_tmp_path, monkeypatch):
    """Fresh-machine scenario: no token at construction (self.bearer is None).
    The daemon self-generates its bearer during auto-spawn; the retried POST
    must re-read it AND rebuild the headers, else it goes out unauthenticated.

    Harness-based: the monkeypatched ``ensure_daemon`` stands in for the daemon
    self-initialising — it writes auth.toml with a fresh bearer and brings up
    the fake UDS server, which records the (now-authenticated) retry request.
    """
    import contextlib

    sp = os.path.join(short_tmp_path, "spendwall.sock")
    token = "swk_spawned_token"

    # No ambient token, and SPENDWALL_DIR points at a dir with no auth.toml yet,
    # so resolve_token() at construction returns None.
    monkeypatch.delenv("SPENDWALL_TOKEN", raising=False)
    monkeypatch.setenv("SPENDWALL_DIR", short_tmp_path)

    stack = contextlib.ExitStack()
    received_holder: dict[str, list] = {}

    def fake_ensure_daemon(*, auto_spawn, socket_path):
        # Daemon self-init: write the fresh bearer where discovery will find it.
        with open(os.path.join(short_tmp_path, "auth.toml"), "w", encoding="utf-8") as f:
            f.write(f'[bearer]\ntokens = ["{token}"]\n')
        # Bring the daemon "up": one 200 response for the retry.
        received_holder["r"] = stack.enter_context(
            fake_uds_server(sp, [(200, b'{"decision":"allowed","alert_caps":[]}')])
        )

    monkeypatch.setattr(
        "spendwall.lifecycle.ensure_daemon", fake_ensure_daemon, raising=True
    )

    try:
        # No bearer passed; auto_spawn on. First POST hits a down daemon
        # (ConnectionError), runs ensure, then retries.
        c = SpendwallClient(socket_path=sp, auto_spawn=True)
        assert c.bearer is None  # nothing to authenticate with at construction
        d = c.policy_check(
            agent_id="a1", provider="openai", model="gpt-4o",
            estimated_cost_cents=1,
        )
        assert d["decision"] == "allowed"
        # The bearer was re-read from the self-generated auth.toml.
        assert c.bearer == token

        received = received_holder["r"]
        # Exactly one served request (the RETRY), and it carried the bearer
        # that only existed after the spawn — proving the re-read + rebuild.
        assert len(received) == 1
        assert f"authorization: bearer {token}".encode() in received[0].lower()
    finally:
        stack.close()


def test_about_returns_daemon_metadata(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = b'{"daemon_version":"0.1.0","api_versions_supported":["v1"]}'
    with fake_uds_server(sp, [(200, body)]):
        c = SpendwallClient(socket_path=sp, bearer="swk_test")
        meta = c.about()
        assert meta["daemon_version"] == "0.1.0"
        assert meta["api_versions_supported"] == ["v1"]


def test_policy_check_sends_request_body(short_tmp_path):
    sp = os.path.join(short_tmp_path, "t.sock")
    body = b'{"decision":"allowed","alert_caps":[]}'
    with fake_uds_server(sp, [(200, body)]) as received:
        c = SpendwallClient(socket_path=sp, bearer="swk_t")
        c.policy_check(
            agent_id="agent-x", provider="anthropic",
            model="claude-3-5-sonnet-20241022",
            estimated_cost_cents=42,
            tags={"env": "test"},
        )
    assert len(received) == 1
    payload = received[0]
    assert b"agent-x" in payload
    assert b"anthropic" in payload
    assert b"claude-3-5-sonnet-20241022" in payload
    assert b"42" in payload
    assert b"env" in payload
