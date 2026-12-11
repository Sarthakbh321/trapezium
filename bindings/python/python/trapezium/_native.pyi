# Type stubs for the Rust extension (bindings/python/src/lib.rs). JSON in, JSON out.

from collections.abc import Callable

def version() -> str: ...
def resolve_config(options_json: str) -> str: ...

class NativeSandbox:
    """A sandbox slot. Methods release the GIL and return JSON envelopes."""

    def __init__(self) -> None: ...
    def open(
        self,
        options_json: str,
        package_dir: str | None = None,
        network_handler: Callable[[str, bytes, float | None], tuple[str, bytes]] | None = None,
    ) -> str: ...
    def call(self, op: str, args_json: str, data: bytes) -> tuple[str, bytes]: ...
