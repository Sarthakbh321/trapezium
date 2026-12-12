"""What a built wheel must contain (``scripts/build-wheel.py``, ``scripts/test-wheel.py``)."""

from __future__ import annotations

import zipfile
from pathlib import Path

WORKER = "trapezium-worker"
#: Pyodide's core. Packages (numpy, pandas, ...) are downloaded when a sandbox installs them.
PYODIDE_FILES = (
    "pyodide.mjs",
    "pyodide.asm.mjs",
    "pyodide.asm.wasm",
    "python_stdlib.zip",
    "pyodide-lock.json",
)
MODULE_FILES = (
    "__init__.py",
    "_config.py",
    "_config_types.py",
    "_native.abi3.so",
    "_native.pyi",
    "_sandbox.py",
    "py.typed",
)
#: Ours, and those of the software inside the wheel (``pnpm notices``).
LICENCES = ("LICENSE", "THIRD_PARTY_LICENSES.txt")
#: PyPI refuses files over 100 MB. The 60 MB budget of `pnpm size` covers
#: the worker and Pyodide; the extension comes on top.
MAX_BYTES = 80_000_000


def inspect(wheel: Path) -> list[str]:
    """The problems with ``wheel``'s contents. Empty when it's fine."""
    problems: list[str] = []
    if "-cp310-abi3-" not in wheel.name:
        problems.append(f"{wheel.name} isn't tagged for every Python from 3.10 (cp310-abi3)")
    if (size := wheel.stat().st_size) > MAX_BYTES:
        problems.append(f"the wheel is {size / 1e6:.1f} MB, over {MAX_BYTES / 1e6:.0f} MB")
    expected = {f"trapezium/{name}" for name in MODULE_FILES}
    expected.add(f"trapezium/runtime/{WORKER}")
    expected |= {f"trapezium/runtime/pyodide/{name}" for name in PYODIDE_FILES}
    with zipfile.ZipFile(wheel) as archive:
        entries = {i.filename: i for i in archive.infolist() if not i.is_dir()}
    files = {name for name in entries if ".dist-info/" not in name}
    problems += [f"{name} is missing from the wheel" for name in sorted(expected - files)]
    problems += [f"{name} shouldn't be in the wheel" for name in sorted(files - expected)]
    worker = entries.get(f"trapezium/runtime/{WORKER}")
    if worker is not None and not (worker.external_attr >> 16) & 0o111:
        problems.append("the worker isn't executable in the wheel")
    for name in LICENCES:
        if not any(n.endswith(f".dist-info/licenses/{name}") for n in entries):
            problems.append(f"{name} is missing from the wheel")
    return problems
