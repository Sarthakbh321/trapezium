from __future__ import annotations

import json
from typing import Literal, cast

from trapezium import _native
from trapezium._config_types import Config, SandboxOptions

#: Why a configuration was rejected. Matches the Node binding's codes exactly.
ConfigErrorCode = Literal[
    "invalid_json",
    "unknown_key",
    "invalid_type",
    "invalid_value",
    "conflict",
    "unknown_preset",
]


class ConfigError(ValueError):
    """A rejected configuration, pointing at the offending key."""

    code: ConfigErrorCode
    #: Dotted path to the key, e.g. ``limits.timeout_s``. Empty for the root.
    path: str
    #: The reason, without the path prefix.
    detail: str

    def __init__(self, code: ConfigErrorCode, path: str, detail: str) -> None:
        super().__init__(f"{path or '(root)'}: {detail}")
        self.code = code
        self.path = path
        self.detail = detail


def resolve_config(options: SandboxOptions | None = None) -> Config:
    """Resolve sandbox options into the effective configuration.

    Applies the defaults, then the preset, then your options. Raises :class:`ConfigError` for
    unknown keys, wrong types or conflicting settings.
    """
    result = json.loads(_native.resolve_config(json.dumps(options if options is not None else {})))
    if "error" in result:
        error = result["error"]
        raise ConfigError(error["code"], error["path"], error["message"])
    return cast("Config", result["ok"])
