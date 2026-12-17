"""What a built wheel must contain (``scripts/build-wheel.py``, ``scripts/test-wheel.py``)."""

from __future__ import annotations

import platform
import re
import sys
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
    "_cli.py",
    "_config.py",
    "_config_types.py",
    "_native.abi3.so",
    "_native.pyi",
    "_sandbox.py",
    "_tools.py",
    "py.typed",
)
#: Ours, and those of the software inside the wheel (``pnpm notices``).
LICENCES = ("LICENSE", "THIRD_PARTY_LICENSES.txt")
#: PyPI refuses files over 100 MB. The 60 MB budget of `pnpm size` covers
#: the worker and Pyodide; the extension comes on top.
MAX_BYTES = 80_000_000


#: The oldest glibc the Linux wheels run on (the manylinux_2_28 tag).
GLIBC = (2, 28)
#: The oldest macOS the wheel installs on: the release the lockdown is tested on (ADR 0032).
MACOS = "26.0"


def built_here(directory: Path) -> list[Path]:
    """The wheels in ``directory`` for this machine's platform."""
    system = "macosx" if sys.platform == "darwin" else "manylinux"
    return sorted(directory.glob(f"*{system}*_{platform.machine()}.whl"))


def glibc_needed(binary: bytes) -> tuple[int, int]:
    """The newest glibc version that ``binary`` names in its symbol versions."""
    found = re.findall(rb"\0GLIBC_(\d+)\.(\d+)", binary)
    return max(((int(major), int(minor)) for major, minor in found), default=(0, 0))


def inspect(wheel: Path) -> list[str]:
    """The problems with ``wheel``'s contents. Empty when it's fine."""
    problems: list[str] = []
    if "-cp310-abi3-" not in wheel.name:
        problems.append(f"{wheel.name} isn't tagged for every Python from 3.10 (cp310-abi3)")
    if "linux" in wheel.name and "manylinux_2_28_" not in wheel.name:
        problems.append(f"{wheel.name} isn't tagged manylinux_2_28")
    if "macosx" in wheel.name and f"-macosx_{MACOS.replace('.', '_')}_" not in wheel.name:
        problems.append(f"{wheel.name} isn't tagged for macOS {MACOS} and later")
    if (size := wheel.stat().st_size) > MAX_BYTES:
        problems.append(f"the wheel is {size / 1e6:.1f} MB, over {MAX_BYTES / 1e6:.0f} MB")
    expected = {f"trapezium/{name}" for name in MODULE_FILES}
    expected.add(f"trapezium/runtime/{WORKER}")
    expected |= {f"trapezium/runtime/pyodide/{name}" for name in PYODIDE_FILES}
    with zipfile.ZipFile(wheel) as archive:
        entries = {i.filename: i for i in archive.infolist() if not i.is_dir()}
        # maturin checks the extension, but knows nothing about the worker.
        if "manylinux" in wheel.name and f"trapezium/runtime/{WORKER}" in entries:
            needed = glibc_needed(archive.read(f"trapezium/runtime/{WORKER}"))
            if not (2, 0) < needed <= GLIBC:
                problems.append(f"the worker needs glibc {needed[0]}.{needed[1]}, over 2.28")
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
