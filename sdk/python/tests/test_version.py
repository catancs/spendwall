"""Unit tests for the pure compat-window version math."""

from __future__ import annotations

from spendwall.version import (
    COMPAT_WINDOW_MAJORS,
    is_within_compat_window,
    parse_major,
)


def test_parse_major_basic():
    assert parse_major("0.0.9") == 0
    assert parse_major("1.2.3") == 1
    assert parse_major("12.0.0") == 12


def test_parse_major_tolerates_suffixes_and_v():
    assert parse_major("1.2.3-rc.1") == 1
    assert parse_major("2.0.0+build.5") == 2
    assert parse_major("v3.1.0") == 3


def test_parse_major_unparseable():
    assert parse_major("unknown") is None
    assert parse_major("") is None


def test_within_window_symmetric():
    assert is_within_compat_window("5.0.0", "5.0.0") is True
    assert is_within_compat_window("7.0.0", "5.0.0") is True  # +2 boundary
    assert is_within_compat_window("3.0.0", "5.0.0") is True  # -2 boundary


def test_outside_window_either_direction():
    assert is_within_compat_window("8.0.0", "5.0.0") is False
    assert is_within_compat_window("2.0.0", "5.0.0") is False


def test_unparseable_never_rejects():
    assert is_within_compat_window("unknown", "5.0.0") is True
    assert is_within_compat_window("50.0.0", "unknown") is True


def test_window_constant():
    assert COMPAT_WINDOW_MAJORS == 2
