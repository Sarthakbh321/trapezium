"""Pin and download the packages the workloads install.

    pnpm workloads:fetch    download what the lock names (hash-checked, needs the network once)
    pnpm workloads:lock     pin the versions the last live run used

``lock`` reads ``target/workloads-live.json``, which ``pnpm workloads:run --live`` writes. A live
run of some workloads updates only their entries. See tests/workloads/README.md.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from lib import ui
from lib.packages import (
    LOCK,
    ROOT,
    PackageError,
    Used,
    fetch,
    make_lock,
    read_lock,
    write_lock,
)

LIVE = ROOT / "target" / "workloads-live.json"
PYODIDE = ROOT / "bindings" / "python" / "python" / "trapezium" / "runtime" / "pyodide"
USAGE = "pnpm workloads:fetch | pnpm workloads:lock"


def supported() -> list[str]:
    """The ids of the supported workloads."""
    command = ["cargo", "xtask", "workloads", "--json"]
    out = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=False)
    if out.returncode != 0:
        ui.die(f"loading the corpus failed:\n{out.stderr.strip()}")
    return [w["id"] for w in json.loads(out.stdout) if w["expect"] == "supported"]


def lock_packages() -> None:
    ui.heading("Pinning the workloads' packages")
    if not LIVE.exists():
        ui.die("no live run to pin; run `pnpm workloads:run --live` first (it uses the network)")
    used: dict[str, Used] = dict(read_lock()["workloads"]) if LOCK.exists() else {}
    used.update(json.loads(LIVE.read_text()))
    ids = supported()
    missing = [i for i in ids if i not in used]
    if missing:
        ui.die(f"no live run has passed for: {', '.join(missing)}")
    lock = make_lock({i: used[i] for i in ids}, PYODIDE)
    write_lock(lock)
    npm = sum(len(p["versions"]) for p in lock["npm"].values())
    ui.ok(
        f"{LOCK.relative_to(ROOT)}: {npm} npm, {len(lock['pypi'])} PyPI and "
        f"{len(lock['pyodide'])} Pyodide packages for {len(ids)} workloads"
    )


def fetch_packages() -> None:
    ui.heading("The workloads' packages")
    downloaded, total = fetch(read_lock())
    ui.ok(f"{downloaded} downloaded, {total - downloaded} already present; every hash matches")


def main(argv: list[str]) -> int:
    commands = {"fetch": fetch_packages, "lock": lock_packages}
    if len(argv) != 1 or argv[0] not in commands:
        ui.die(f"usage: {USAGE}")
    try:
        commands[argv[0]]()
    except PackageError as e:
        ui.die(str(e))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
