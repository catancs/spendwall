"""Lifecycle contract tests against a fake spendwall-daemon executable.

The fake binds <config-dir>/spendwall.sock and serves /v1/health, /v1/about
and /v1/policy/check; if the socket is already bound it exits 0, mimicking the
real daemon's flock attach semantics. It self-reaps after 30s so failed tests
cannot leak processes. Socket paths live under /tmp (macOS AF_UNIX 104-char
limit — same constraint as tests/test_client.py).
"""

from __future__ import annotations

import os
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from typing import Iterator

import pytest

from spendwall.client import SpendwallClient
from spendwall.errors import (
    DaemonNotRunningError,
    DaemonSpawnError,
    SpendwallVersionMismatch,
)
from spendwall.lifecycle import ensure_daemon

FAKE_DAEMON = '''
import json, os, socket, sys, threading, time

dir_idx = sys.argv.index("--config-dir")
cfg = sys.argv[dir_idx + 1]
sock_path = os.path.join(cfg, "spendwall.sock")
threading.Timer(30.0, lambda: os._exit(0)).start()  # self-reap
if os.environ.get("FAKE_DAEMON_NEVER_BIND") == "1":
    time.sleep(60)
    sys.exit(0)
time.sleep(float(os.environ.get("FAKE_DAEMON_DELAY", "0")))
if os.path.exists(sock_path):
    sys.exit(0)  # attach
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
try:
    srv.bind(sock_path)
except OSError:
    sys.exit(0)  # attach (lost the bind race)
srv.listen(8)
api_versions = json.loads(os.environ.get("FAKE_DAEMON_API_VERSIONS", '["v1"]'))
daemon_version = os.environ.get("FAKE_DAEMON_VERSION", "1.0.0")
about = {"daemon_version": daemon_version, "api_versions_supported": api_versions}
deprecation = json.loads(os.environ.get("FAKE_DAEMON_DEPRECATION", "null"))
if deprecation is not None:
    about["deprecation"] = deprecation
BODIES = {
    "/v1/health": {"status": "ok"},
    "/v1/about": about,
    "/v1/policy/check": {"decision": "allowed", "alert_caps": []},
}
while True:
    conn, _ = srv.accept()
    data = b""
    conn.settimeout(1.0)
    try:
        while b"\\r\\n\\r\\n" not in data:
            chunk = conn.recv(4096)
            if not chunk:
                break
            data += chunk
        head = data.split(b"\\r\\n\\r\\n", 1)[0].decode(errors="ignore")
        path = head.split(" ")[1] if " " in head else "?"
        body_len = 0
        for line in head.split("\\r\\n"):
            if line.lower().startswith("content-length:"):
                body_len = int(line.split(":", 1)[1].strip())
        got = len(data) - (data.find(b"\\r\\n\\r\\n") + 4)
        while got < body_len:
            chunk = conn.recv(4096)
            if not chunk:
                break
            got += len(chunk)
        body = json.dumps(BODIES.get(path, {})).encode()
        status = b"200 OK" if path in BODIES else b"404 NF"
        conn.sendall(
            b"HTTP/1.1 " + status + b"\\r\\ncontent-type: application/json\\r\\n"
            b"content-length: " + str(len(body)).encode() + b"\\r\\n\\r\\n" + body
        )
    except OSError:
        pass
    finally:
        conn.close()
'''


@pytest.fixture
def sw_dir(monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    d = tempfile.mkdtemp(prefix="sw_", dir="/tmp")
    for k in (
        "SPENDWALL_SOCKET",
        "SPENDWALL_TOKEN",
        "SPENDWALL_AUTOSPAWN",
        "SPENDWALL_DAEMON_BIN",
        "FAKE_DAEMON_DELAY",
        "FAKE_DAEMON_NEVER_BIND",
        "FAKE_DAEMON_API_VERSIONS",
        "FAKE_DAEMON_VERSION",
        "FAKE_DAEMON_DEPRECATION",
    ):
        monkeypatch.delenv(k, raising=False)
    monkeypatch.setenv("SPENDWALL_DIR", d)
    try:
        yield d
    finally:
        shutil.rmtree(d, ignore_errors=True)


def write_fake_daemon(sw_dir: str, monkeypatch: pytest.MonkeyPatch) -> str:
    bin_path = os.path.join(sw_dir, "fake-spendwall-daemon")
    with open(bin_path, "w", encoding="utf-8") as f:
        # Pin the shebang to the test interpreter, not whatever python3 is
        # ambient on PATH.
        f.write(f"#!{sys.executable}{FAKE_DAEMON}")
    os.chmod(bin_path, os.stat(bin_path).st_mode | stat.S_IXUSR)
    monkeypatch.setenv("SPENDWALL_DAEMON_BIN", bin_path)
    return bin_path


def test_reuses_healthy_daemon(sw_dir, monkeypatch):
    bin_path = write_fake_daemon(sw_dir, monkeypatch)
    proc = subprocess.Popen([bin_path, "--config-dir", sw_dir])
    try:
        deadline = time.monotonic() + 5
        while not os.path.exists(os.path.join(sw_dir, "spendwall.sock")):
            assert time.monotonic() < deadline, "fake daemon never bound"
            time.sleep(0.05)
        r = ensure_daemon()
        assert r["spawned"] is False
        assert r["daemon_version"] == "1.0.0"
    finally:
        proc.terminate()
        proc.wait(timeout=5)


def test_raises_daemon_not_running_without_autospawn(sw_dir, monkeypatch):
    # Auto-spawn defaults ON; this test exercises the explicit opt-out path.
    monkeypatch.setenv("SPENDWALL_AUTOSPAWN", "0")
    with pytest.raises(DaemonNotRunningError):
        ensure_daemon()


def test_autospawn_spawns_daemon(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    r = ensure_daemon(auto_spawn=True)
    assert r["spawned"] is True
    assert r["daemon_version"] == "1.0.0"


def test_env_autospawn(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("SPENDWALL_AUTOSPAWN", "1")
    assert ensure_daemon()["spawned"] is True


def test_polls_through_slow_boot(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("FAKE_DAEMON_DELAY", "0.3")
    assert ensure_daemon(auto_spawn=True)["spawned"] is True


def test_timeout_points_at_daemon_log(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("FAKE_DAEMON_NEVER_BIND", "1")
    with pytest.raises(DaemonSpawnError, match="daemon.log"):
        ensure_daemon(auto_spawn=True, timeout_seconds=0.8)


def test_autospawn_refuses_custom_socket(sw_dir, monkeypatch):
    # Guard mirrors the TypeScript SDK: the daemon binds only
    # $SPENDWALL_DIR/spendwall.sock, so auto-spawn for a custom socket would
    # start a daemon we can never reach. Must fail fast without spawning.
    write_fake_daemon(sw_dir, monkeypatch)
    custom = os.path.join(sw_dir, "elsewhere.sock")
    with pytest.raises(DaemonSpawnError, match="custom socket path"):
        ensure_daemon(auto_spawn=True, socket_path=custom)
    # No spawn happened: ensure_daemon creates daemon.log just before Popen,
    # so its absence proves the guard fired first.
    assert not os.path.exists(os.path.join(sw_dir, "daemon.log"))


def test_missing_daemon_bin_fails_fast(sw_dir, monkeypatch):
    monkeypatch.setenv("SPENDWALL_DAEMON_BIN", os.path.join(sw_dir, "nope"))
    with pytest.raises(DaemonSpawnError):
        ensure_daemon(auto_spawn=True)


def test_binary_not_on_path_fails_fast(sw_dir, monkeypatch):
    monkeypatch.setenv("PATH", sw_dir)  # exists, holds no spendwall-daemon
    with pytest.raises(DaemonSpawnError):
        ensure_daemon(auto_spawn=True)


def test_concurrent_ensures_are_safe(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(lambda _: ensure_daemon(auto_spawn=True), range(4)))
    assert all(r["daemon_version"] == "1.0.0" for r in results)
    assert any(r["spawned"] for r in results)


def test_version_mismatch_raises(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("FAKE_DAEMON_API_VERSIONS", '["v2"]')
    with pytest.raises(SpendwallVersionMismatch):
        ensure_daemon(auto_spawn=True)


def test_rejects_daemon_outside_window(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("FAKE_DAEMON_VERSION", "50.0.0")
    with pytest.raises(SpendwallVersionMismatch):
        ensure_daemon(auto_spawn=True)


def test_unparseable_daemon_version_not_rejected(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("FAKE_DAEMON_VERSION", "unknown")
    r = ensure_daemon(auto_spawn=True)
    assert r["daemon_version"] == "unknown"


def test_deprecation_notice_warns(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    monkeypatch.setenv("FAKE_DAEMON_DEPRECATION", '{"message": "upgrade soon"}')
    with pytest.warns(UserWarning, match="upgrade soon"):
        ensure_daemon(auto_spawn=True)


def test_client_lazy_autospawn(sw_dir, monkeypatch):
    write_fake_daemon(sw_dir, monkeypatch)
    client = SpendwallClient(
        socket_path=os.path.join(sw_dir, "spendwall.sock"),
        bearer="swk_test",
        auto_spawn=True,
        fail_open=False,
    )
    d = client.policy_check(
        agent_id="a", provider="openai", model="gpt-4o", estimated_cost_cents=1
    )
    assert d["decision"] == "allowed"


def test_client_strict_raises_daemon_not_running(sw_dir):
    client = SpendwallClient(
        socket_path=os.path.join(sw_dir, "spendwall.sock"),
        bearer="swk_test",
        fail_open=False,
        auto_spawn=False,  # auto-spawn defaults ON; pin the no-spawn path
    )
    with pytest.raises(DaemonNotRunningError):
        client.policy_check(
            agent_id="a", provider="openai", model="gpt-4o", estimated_cost_cents=1
        )


def test_fail_open_survives_broken_autospawn(sw_dir, monkeypatch):
    """A broken auto-spawn path (DaemonSpawnError) must not crash a fail-open
    client — the documented "MUST NOT bring down user agents" guarantee."""
    monkeypatch.setenv("SPENDWALL_DAEMON_BIN", os.path.join(sw_dir, "nope"))
    client = SpendwallClient(
        socket_path=os.path.join(sw_dir, "spendwall.sock"),
        bearer="swk_test",
        auto_spawn=True,
        fail_open=True,
    )
    d = client.policy_check(
        agent_id="a", provider="openai", model="gpt-4o", estimated_cost_cents=1
    )
    assert d == {"decision": "allowed", "alert_caps": []}
    assert (
        client.observe(
            {"agent_id": "a", "provider": "openai", "outcome": "success"}
        )
        is None
    )


def test_fail_open_observe_first_survives_broken_autospawn(sw_dir, monkeypatch):
    """Same guarantee when observe() is the call that triggers the ensure."""
    monkeypatch.setenv("SPENDWALL_DAEMON_BIN", os.path.join(sw_dir, "nope"))
    client = SpendwallClient(
        socket_path=os.path.join(sw_dir, "spendwall.sock"),
        bearer="swk_test",
        auto_spawn=True,
        fail_open=True,
    )
    assert (
        client.observe(
            {"agent_id": "a", "provider": "openai", "outcome": "success"}
        )
        is None
    )


def test_strict_broken_autospawn_raises_spawn_error(sw_dir, monkeypatch):
    """Strict clients keep the informative DaemonSpawnError."""
    monkeypatch.setenv("SPENDWALL_DAEMON_BIN", os.path.join(sw_dir, "nope"))
    client = SpendwallClient(
        socket_path=os.path.join(sw_dir, "spendwall.sock"),
        bearer="swk_test",
        auto_spawn=True,
        fail_open=False,
    )
    with pytest.raises(DaemonSpawnError):
        client.policy_check(
            agent_id="a", provider="openai", model="gpt-4o", estimated_cost_cents=1
        )


def test_resolve_bundled_binary_found(tmp_path):
    from spendwall.lifecycle import resolve_bundled_binary
    bin_dir = tmp_path / "_bin"
    bin_dir.mkdir(parents=True)
    p = bin_dir / "spendwall-daemon"
    p.write_text("#!/bin/sh\necho ok\n")
    p.chmod(0o755)
    assert resolve_bundled_binary("spendwall-daemon", package_dir=str(tmp_path)) == str(p)


def test_resolve_bundled_binary_absent(tmp_path):
    from spendwall.lifecycle import resolve_bundled_binary
    assert resolve_bundled_binary("spendwall-daemon", package_dir=str(tmp_path)) is None


def test_resolve_bundled_binary_not_executable(tmp_path):
    from spendwall.lifecycle import resolve_bundled_binary
    bin_dir = tmp_path / "_bin"
    bin_dir.mkdir(parents=True)
    p = bin_dir / "spendwall-daemon"
    p.write_text("#!/bin/sh\necho ok\n")
    p.chmod(0o644)  # not executable
    assert resolve_bundled_binary("spendwall-daemon", package_dir=str(tmp_path)) is None
