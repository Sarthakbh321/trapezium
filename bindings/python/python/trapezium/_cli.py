"""The ``trapezium`` command (``trapezium mcp``). The work is done in the native module, shared
with the npm package's ``trapezium`` bin."""

from __future__ import annotations

import signal
import sys
from pathlib import Path

from trapezium import _native


def main() -> None:
    # The server blocks in native code, where Python's own Ctrl-C handling can't run.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    sys.exit(_native.cli_main(sys.argv[1:], str(Path(__file__).resolve().parent)))


if __name__ == "__main__":
    main()
