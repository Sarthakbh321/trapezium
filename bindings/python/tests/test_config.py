import re

import pytest
import trapezium
from trapezium import ConfigError, resolve_config


def test_defaults_are_secure() -> None:
    config = resolve_config()
    assert config["network"]["mode"] == "off"
    assert config["isolation"]["minimum"] == "locked"


def test_config_error_points_at_the_key() -> None:
    with pytest.raises(ConfigError) as info:
        resolve_config({"limits": {"timeout": 5}})  # pyright: ignore[reportArgumentType]
    assert info.value.code == "unknown_key"
    assert info.value.path == "limits.timeout"
    assert str(info.value).startswith("limits.timeout: unknown field")


def test_config_error_is_a_value_error() -> None:
    with pytest.raises(ValueError, match=r"^\(root\): "):
        resolve_config([])  # pyright: ignore[reportArgumentType]


def test_version() -> None:
    assert re.match(r"^\d+\.\d+\.\d+", trapezium.__version__)
