"""Install the built wheel the way a user does, and use it.

    pnpm wheel:test [WHEEL]        # default: the one in target/wheels

Creates an empty virtual environment outside the repository, installs the wheel with pip, and runs
``scripts/lib/wheel_smoke.py`` there with an empty environment, so nothing from the checkout can
help. It needs no network.
"""

from __future__ import annotations

import platform
import shutil
import subprocess
import sys
import tempfile
import venv
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from lib import ui
from lib.wheel import WORKER, built_here, inspect

ROOT = Path(__file__).resolve().parent.parent


def run(*command: str | Path, cwd: Path, quiet: bool = False) -> str:
    """The command's output. ``quiet``: anything on stderr is a failure too."""
    env = {"HOME": str(cwd), "PATH": "/usr/bin:/bin", "PIP_DISABLE_PIP_VERSION_CHECK": "1"}
    done = subprocess.run(
        [str(c) for c in command], cwd=cwd, env=env, capture_output=True, text=True
    )
    if done.returncode != 0 or (quiet and done.stderr):
        print(done.stdout + done.stderr, file=sys.stderr)
        why = f"failed ({done.returncode})" if done.returncode else "printed to stderr"
        ui.die(f"`{Path(command[0]).name}` {why}")
    return done.stdout + done.stderr


def main() -> None:
    wheels = [Path(a).resolve() for a in sys.argv[1:]] or built_here(ROOT / "target" / "wheels")
    if len(wheels) != 1:
        ui.die(f"expected one wheel, found {len(wheels)}: run `pnpm wheel:build`")
    wheel = wheels[0]
    ui.heading(f"Wheel · {wheel.name}")
    if problems := inspect(wheel):
        for problem in problems:
            ui.error(problem)
        sys.exit(1)
    ui.ok("contents")

    with tempfile.TemporaryDirectory(prefix="trapezium-wheel-") as name:
        home = Path(name).resolve()
        venv.create(home / "venv", with_pip=True)
        python = home / "venv" / "bin" / "python"
        run(python, "-m", "pip", "install", "--no-index", wheel, cwd=home)
        ui.ok(f"installs with pip (Python {platform.python_version()})")
        if sys.platform == "darwin":
            # Apple silicon kills a program without a valid signature (ours is ad-hoc).
            package = next((home / "venv" / "lib").glob("python*/site-packages/trapezium"))
            for binary in (package / "runtime" / WORKER, package / "_native.abi3.so"):
                run("/usr/bin/codesign", "--verify", "--strict", binary, cwd=home)
            ui.ok("signatures are valid")
        shutil.copyfile(ROOT / "scripts" / "lib" / "wheel_smoke.py", home / "smoke.py")
        for line in run(python, "smoke.py", cwd=home, quiet=True).splitlines():
            ui.ok(line)


if __name__ == "__main__":
    main()
