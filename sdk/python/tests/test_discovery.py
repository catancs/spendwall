"""Discovery precedence matrix: env vars vs auth.toml vs defaults."""

from __future__ import annotations

import pytest

from spendwall.discovery import (
    parse_bearer_token,
    resolve_dir,
    resolve_socket_path,
    resolve_token,
)

AUTH_TOML = """# Spendwall auth — machine-managed, do not edit
[bearer]
tokens = ["swk_file_token"]

[session]
secret = "aabb"
"""


@pytest.fixture(autouse=True)
def clean_env(monkeypatch: pytest.MonkeyPatch) -> None:
    for k in ("SPENDWALL_DIR", "SPENDWALL_SOCKET", "SPENDWALL_TOKEN"):
        monkeypatch.delenv(k, raising=False)


def test_resolve_dir_prefers_env(monkeypatch, tmp_path):
    monkeypatch.setenv("SPENDWALL_DIR", str(tmp_path))
    assert resolve_dir() == str(tmp_path)


def test_resolve_dir_defaults_to_home_spendwall():
    assert resolve_dir().endswith("/.spendwall")


def test_socket_prefers_env(monkeypatch):
    monkeypatch.setenv("SPENDWALL_SOCKET", "/x/y.sock")
    assert resolve_socket_path() == "/x/y.sock"


def test_socket_derives_from_dir(monkeypatch, tmp_path):
    monkeypatch.setenv("SPENDWALL_DIR", str(tmp_path))
    assert resolve_socket_path() == str(tmp_path / "spendwall.sock")


def test_token_env_beats_auth_toml(monkeypatch, tmp_path):
    (tmp_path / "auth.toml").write_text(AUTH_TOML)
    monkeypatch.setenv("SPENDWALL_DIR", str(tmp_path))
    monkeypatch.setenv("SPENDWALL_TOKEN", "swk_env")
    assert resolve_token() == "swk_env"


def test_token_from_auth_toml(monkeypatch, tmp_path):
    (tmp_path / "auth.toml").write_text(AUTH_TOML)
    monkeypatch.setenv("SPENDWALL_DIR", str(tmp_path))
    assert resolve_token() == "swk_file_token"


def test_token_none_when_file_missing(monkeypatch, tmp_path):
    monkeypatch.setenv("SPENDWALL_DIR", str(tmp_path))
    assert resolve_token() is None


def test_parse_ignores_comments_and_other_sections():
    assert parse_bearer_token(AUTH_TOML) == "swk_file_token"


def test_parse_empty_tokens_array():
    assert parse_bearer_token("[bearer]\ntokens = []\n") is None


def test_parse_missing_bearer_section():
    assert parse_bearer_token('[session]\nsecret = "x"\n') is None


def test_parse_garbage():
    assert parse_bearer_token("not toml at all }{") is None


def test_parse_first_of_multiple_tokens():
    assert parse_bearer_token('[bearer]\ntokens = ["swk_a", "swk_b"]\n') == "swk_a"


def test_env_auto_spawn_defaults_on(monkeypatch):
    from spendwall.discovery import env_auto_spawn
    monkeypatch.delenv("SPENDWALL_AUTOSPAWN", raising=False)
    assert env_auto_spawn() is True


def test_env_auto_spawn_opt_out(monkeypatch):
    from spendwall.discovery import env_auto_spawn
    for v in ("0", "false"):
        monkeypatch.setenv("SPENDWALL_AUTOSPAWN", v)
        assert env_auto_spawn() is False
    monkeypatch.setenv("SPENDWALL_AUTOSPAWN", "1")
    assert env_auto_spawn() is True
