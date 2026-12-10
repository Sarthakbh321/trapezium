"""Runs the shared conformance cases (tests/conformance) through the Python binding."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any, cast

import pytest
from trapezium import ConfigError, SandboxOptions, resolve_config

ROOT = Path(__file__).resolve().parents[3]
CASES = sorted((ROOT / "tests/conformance/cases/config").glob("*.json"))


def contains(actual: Any, expected: Any) -> bool:
    """Objects: every expected key must match. Arrays and scalars: equal."""
    if isinstance(actual, dict) and isinstance(expected, dict):
        a = cast("dict[str, Any]", actual)
        return all(
            k in a and contains(a[k], v) for k, v in cast("dict[str, Any]", expected).items()
        )
    return bool(actual == expected)


@pytest.mark.parametrize("path", CASES, ids=[p.stem for p in CASES])
def test_case(path: Path) -> None:
    case = json.loads(path.read_text())
    options = cast("SandboxOptions", case["input"])
    expect = case["expect"]
    if "ok" in expect:
        assert contains(resolve_config(options), expect["ok"])
    else:
        with pytest.raises(ConfigError) as info:
            resolve_config(options)
        assert (info.value.code, info.value.path) == (
            expect["error"]["code"],
            expect["error"]["path"],
        )


def test_empty_options_match_committed_defaults() -> None:
    defaults = json.loads((ROOT / "schema/defaults.json").read_text())
    assert resolve_config() == defaults


def test_cases_exist() -> None:
    assert len(CASES) > 0
