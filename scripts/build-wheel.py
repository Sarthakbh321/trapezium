"""Build the Python wheel for this machine's platform, with the worker and Pyodide inside.

    pnpm wheel:build        # needs `pnpm pyodide:fetch`; writes target/wheels/*.whl

On Linux, ``scripts/linux-packages.sh build`` runs this in a container with an old glibc.

The package is assembled in ``target/wheel-stage`` from the files git tracks, so nothing from a
development checkout (debug builds, links, extra Pyodide packages) can end up in the wheel. Only the
platform's own wheel is built: the engine can't be cross-compiled everywhere we ship.

There is no source distribution. Building one needs the whole repository, so on a platform without a
wheel pip should say that there isn't one instead of starting a build that fails.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from lib import ui
from lib.wheel import LICENCES, MACOS, PYODIDE_FILES, WORKER, built_here, inspect

ROOT = Path(__file__).resolve().parent.parent
PACKAGE = ROOT / "bindings" / "python"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
STAGE = ROOT / "target" / "wheel-stage"
OUT = ROOT / "target" / "wheels"


def run(*command: str | Path, cwd: Path = ROOT, **env: str) -> None:
    done = subprocess.run([str(c) for c in command], cwd=cwd, env={**os.environ, **env})
    if done.returncode != 0:
        ui.die(f"`{' '.join(str(c) for c in command)}` failed ({done.returncode})")


def pyodide_dir() -> Path:
    """The Pyodide release the host library expects, as ``pnpm pyodide:fetch`` wrote it."""
    source = (ROOT / "crates" / "core" / "src" / "sandbox.rs").read_text()
    found = re.search(r'PYODIDE_VERSION: &str = "([^"]+)"', source)
    if found is None:
        ui.die("no PYODIDE_VERSION in crates/core/src/sandbox.rs")
    directory = ROOT / "target" / "pyodide" / found[1]
    missing = [name for name in PYODIDE_FILES if not (directory / name).is_file()]
    if missing:
        ui.die(f"Pyodide {found[1]} isn't complete (no {missing[0]}): run `pnpm pyodide:fetch`")
    return directory


def stage(pyodide: Path) -> None:
    shutil.rmtree(STAGE, ignore_errors=True)
    tracked = subprocess.run(
        ["git", "ls-files", "-z", "pyproject.toml", "README.md", "python"],
        cwd=PACKAGE,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    for name in filter(None, tracked.split("\0")):
        to = STAGE / name
        to.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(PACKAGE / name, to)
    for name in LICENCES:
        shutil.copyfile(ROOT / name, STAGE / name)

    runtime = STAGE / "python" / "trapezium" / "runtime"
    (runtime / "pyodide").mkdir(parents=True)
    shutil.copyfile(TARGET / "release" / WORKER, runtime / WORKER)
    (runtime / WORKER).chmod(0o755)
    for name in PYODIDE_FILES:
        shutil.copyfile(pyodide / name, runtime / "pyodide" / name)

    # maturin reads `pyproject.toml` from the stage, and the crate from the repository.
    config = (STAGE / "pyproject.toml").read_text()
    manifest = (PACKAGE / "Cargo.toml").as_posix()
    staged = config.replace("[tool.maturin]\n", f'[tool.maturin]\nmanifest-path = "{manifest}"\n')
    licences = ", ".join(f'"{name}"' for name in LICENCES)
    staged = staged.replace("[project]\n", f"[project]\nlicense-files = [{licences}]\n")
    if "manifest-path" not in staged or "license-files" not in staged:
        ui.die("bindings/python/pyproject.toml has no [project] or [tool.maturin] table")
    (STAGE / "pyproject.toml").write_text(staged)


def main() -> None:
    ui.heading("Python wheel")
    pyodide = pyodide_dir()
    run("cargo", "build", "--release", "--locked", "-p", "trapezium-worker")
    stage(pyodide)
    for old in built_here(OUT):
        old.unlink()
    maturin = [sys.executable, "-m", "maturin", "build", "--release", "--locked"]
    compatibility = "manylinux_2_28" if sys.platform == "linux" else "pypi"
    # The wheel's tag comes from this: pip refuses it on a macOS we haven't tested.
    target = {"MACOSX_DEPLOYMENT_TARGET": MACOS} if sys.platform == "darwin" else {}
    run(*maturin, "--compatibility", compatibility, "--out", OUT, cwd=STAGE, **target)
    wheels = built_here(OUT)
    if len(wheels) != 1:
        ui.die(f"expected one wheel in {OUT}, found {len(wheels)}")
    problems = inspect(wheels[0])
    for problem in problems:
        ui.error(problem)
    if problems:
        sys.exit(1)
    size = wheels[0].stat().st_size / 1e6
    ui.ok(f"{wheels[0].relative_to(ROOT)} ({size:.1f} MB)")


if __name__ == "__main__":
    main()
