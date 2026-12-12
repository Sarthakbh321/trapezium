# pyright: basic
# (Glue over untyped document readers; the bindings themselves are checked strictly.)
"""Run the workload corpus (tests/workloads) through the public Python API.

    pnpm workloads:run [--live [--all]] [--verbose] [--corpus FILE] [FILTER ...]

Each workload gets a fresh ``Sandbox``: its packages are installed, its files written, its steps
run in order, and the files it leaves behind are re-read on the host by independent readers
(pypdf, openpyxl, python-docx, python-pptx, the standard library). See tests/workloads/README.md.

- By default only ``supported`` workloads run, and any that doesn't pass fails the run (the gate).
  Packages come from a registry on localhost serving what ``packages.lock.json`` pins, so the run
  needs no network (``pnpm workloads:fetch`` downloads the files once).
- ``--live`` installs from the real registries instead: what users get today. It notes the versions
  it used in ``target/workloads-live.json``, for ``pnpm workloads:lock``.
- ``--all`` also runs ``gap`` and ``unsupported`` ones, to see what the gaps still block and
  whether ``unsupported`` ones fail with their documented error: the sandbox raises it, or the
  step exits nonzero naming it on stderr (exit 127 for ``command_not_found``). They never fail
  the run. It needs ``--live``: only the supported workloads' packages are pinned.
- ``--corpus`` reads the corpus from a file made with ``cargo xtask workloads --json``, where
  there is no Rust toolchain.
- ``FILTER`` keeps workloads whose id contains any of the given strings.

``sh`` steps run through ``Sandbox.shell``. A workload's recorded ``network`` responses are served
by a network handler, with the network allowlisted to their hosts: requests to other hosts are
refused by the sandbox's policy (``network_denied``), and requests for other pages fail. A step
the API can't drive yet (``snapshot``, ``restore``) makes a workload *blocked*.
"""

from __future__ import annotations

import csv
import io
import json
import re
import subprocess
import sys
import tarfile
import time
import zipfile
from collections.abc import Callable, Iterator
from contextlib import nullcontext
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from urllib.parse import parse_qsl, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))

from lib import ui
from lib.packages import PackageError, PinnedRegistry, Used, artifacts, read_lock, verified
from trapezium import HttpRequest, HttpResponse, Language, Sandbox, SandboxError, SandboxOptions

ROOT = Path(__file__).resolve().parent.parent
CORPUS = ROOT / "tests" / "workloads"
RUN_STEPS = ("python", "js", "ts", "sh")
LANGUAGES: dict[str, Language] = {"python": "python", "js": "javascript", "ts": "typescript"}
OUTPUT_EXCERPT = 1200
LIVE = ROOT / "target" / "workloads-live.json"
SITE_PACKAGES = "/usr/local/lib/python3.14/site-packages"
USAGE = "pnpm workloads:run [--live [--all]] [--verbose] [--corpus FILE] [FILTER ...]"


class CheckFailed(Exception):
    """A step or output didn't match what the workload expects."""


class Blocked(Exception):
    """The workload needs something the API can't do yet."""


@dataclass
class Outcome:
    status: str  # "pass", "fail", "blocked"
    detail: str = ""
    seconds: float = 0.0
    log: list[str] = field(default_factory=list[str])
    used: Used | None = None  # With --live: the package versions it ended up with.


def load(filters: list[str], path: str | None) -> list[dict[str, Any]]:
    corpus: list[dict[str, Any]] = json.loads(Path(path).read_text() if path else export_corpus())
    if filters:
        corpus = [w for w in corpus if any(f in w["id"] for f in filters)]
    return corpus


def export_corpus() -> str:
    out = subprocess.run(
        ["cargo", "xtask", "workloads", "--json"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if out.returncode != 0:
        ui.die(f"loading the corpus failed:\n{out.stderr.strip()}")
    return out.stdout


def expectation(workload: dict[str, Any]) -> str:
    expect = workload["expect"]
    if expect == "supported":
        return "supported"
    if "gap" in expect:
        return "gap: " + ", ".join(expect["gap"])
    return "unsupported"


def host_options() -> SandboxOptions:
    if sys.platform in ("linux", "darwin"):
        return {}
    return {"isolation": {"minimum": "process"}}


# Recorded network responses.


def _url_key(url: str) -> tuple[str, str, str, tuple[tuple[str, str], ...]]:
    """A URL compared by scheme, host and port, path and query parameters (in any order)."""
    parts = urlsplit(url)
    port = parts.port or {"http": 80, "https": 443}.get(parts.scheme, 0)
    netloc = f"{(parts.hostname or '').lower()}:{port}"
    return (parts.scheme, netloc, parts.path or "/", tuple(sorted(parse_qsl(parts.query))))


def network_setup(
    workload: dict[str, Any],
) -> tuple[SandboxOptions, Callable[[HttpRequest], HttpResponse] | None]:
    """The network allowlist and handler serving a workload's recorded responses."""
    recorded = workload["network"]
    if not recorded:
        return {}, None
    base = CORPUS / workload["id"]
    pages: dict[tuple[str, str, str, tuple[tuple[str, str], ...]], HttpResponse] = {}
    hosts: set[str] = set()
    for entry in recorded:
        body = (base / entry["fixture"]).read_bytes() if entry.get("fixture") else entry["body"]
        headers = [("content-type", entry["content_type"])] if entry.get("content_type") else []
        key = _url_key(entry["url"])
        pages[key] = HttpResponse(status=entry["status"], headers=headers, body=body)
        hosts.add(key[1])

    def handler(request: HttpRequest) -> HttpResponse:
        page = pages.get(_url_key(request.url))
        if page is None:
            msg = f"no recorded response for {request.method} {request.url}"
            raise LookupError(msg)
        return page

    return {"network": {"mode": "allowlist", "allow": sorted(hosts)}}, handler


# Running.


def run(workload: dict[str, Any], options: SandboxOptions, *, note_used: bool = False) -> Outcome:
    start = time.monotonic()
    outcome = Outcome("pass")
    try:
        for step in workload["steps"]:
            for kind in ("snapshot", "restore"):
                if step.get(kind) is not None:
                    raise Blocked(f"has a `{kind}` step")
        network, handler = network_setup(workload)
        with Sandbox(**{**options, **network}, network_handler=handler) as sb:
            execute(sb, workload, outcome)
            if note_used:
                outcome.used = packages_in(sb, workload)
    except Blocked as e:
        outcome.status, outcome.detail = "blocked", str(e)
    except CheckFailed as e:
        outcome.status, outcome.detail = "fail", str(e)
    except SandboxError as e:
        outcome.status, outcome.detail = "fail", f"{e.code}: {e}"
    outcome.seconds = time.monotonic() - start
    return outcome


def execute(sb: Sandbox, workload: dict[str, Any], outcome: Outcome) -> None:
    packages = workload["packages"]
    if packages["npm"] or packages["pypi"]:
        try:
            sb.install(npm=packages["npm"], pypi=packages["pypi"])
        except SandboxError as e:
            raise CheckFailed(f"install: {e.code}: {e}") from e
    base = CORPUS / workload["id"]
    for path, spec in workload["files"].items():
        data = (base / spec["fixture"]).read_bytes() if isinstance(spec, dict) else spec
        sb.fs.write(path, data)
    for n, step in enumerate(workload["steps"], start=1):
        run_step(sb, n, step, outcome)
    for spec in workload["outputs"]:
        try:
            data = sb.fs.read(spec["path"])
        except SandboxError as e:
            raise CheckFailed(f"output {spec['path']}: {e.code}") from e
        check_output(spec, data)


def packages_in(sb: Sandbox, workload: dict[str, Any]) -> Used:
    """The versions of every package installed in the sandbox, by the runner or by a script."""
    npm: set[str] = set()
    for directory in npm_packages(sb, "/workspace"):
        try:
            manifest = json.loads(sb.fs.read(f"{directory}/package.json"))
        except SandboxError:
            continue
        npm.add(f"{manifest['name']}@{manifest['version']}")
    pypi: set[str] = set()
    if sb.fs.exists(SITE_PACKAGES):
        for entry in sb.fs.list(SITE_PACKAGES):
            if entry.name.endswith(".dist-info"):
                name, _, version = entry.name.removesuffix(".dist-info").partition("-")
                pypi.add(f"{name}=={version}")
    scripts = [step["sh"] or "" for step in workload["steps"]]
    python = workload["packages"]["pypi"] or any("pip " in script for script in scripts)
    pyodide = pyodide_packages(sb) if python else []
    return {"npm": sorted(npm), "pypi": sorted(pypi), "pyodide": pyodide}


def npm_packages(sb: Sandbox, directory: str) -> Iterator[str]:
    """The package directories in every `node_modules` under ``directory``, nested ones included."""
    for entry in sb.fs.list(directory):
        path = f"{directory}/{entry.name}"
        if entry.kind != "directory":
            continue
        if entry.name != "node_modules":
            yield from npm_packages(sb, path)
            continue
        for child in sb.fs.list(path):
            if child.kind != "directory" or child.name.startswith("."):
                continue
            scoped = sb.fs.list(f"{path}/{child.name}") if child.name.startswith("@") else []
            names = [f"{child.name}/{s.name}" for s in scoped] or [child.name]
            for name in names:
                yield f"{path}/{name}"
                if sb.fs.exists(f"{path}/{name}/node_modules"):
                    yield from npm_packages(sb, f"{path}/{name}")


def pyodide_packages(sb: Sandbox) -> list[str]:
    """The packages loaded from Pyodide's distribution: they live in the interpreter, not in the
    sandbox's files."""
    code = "import json, pyodide_js\nprint(json.dumps(list(pyodide_js.loadedPackages.to_py())))"
    result = sb.run_python(code)
    if result.exit_code != 0:
        raise CheckFailed(f"listing Pyodide's packages: {error_line(result.stderr)}")
    names: list[str] = json.loads(result.stdout)
    return sorted(re.sub(r"[-_.]+", "-", name).lower() for name in names)


def run_step(sb: Sandbox, n: int, step: dict[str, Any], outcome: Outcome) -> None:
    kind = next(k for k in RUN_STEPS if step.get(k) is not None)
    expected_error = step.get("error")
    try:
        result = sb.shell(step[kind]) if kind == "sh" else sb.run(LANGUAGES[kind], step[kind])
    except SandboxError as e:
        if expected_error == e.code:
            return
        raise CheckFailed(f"step {n} ({kind}): {e.code}: {e}") from e
    outcome.log.append(f"step {n} ({kind}): exit {result.exit_code}")
    if result.stdout:
        outcome.log.append(excerpt("stdout", result.stdout))
    if result.stderr:
        outcome.log.append(excerpt("stderr", result.stderr))
    if expected_error is not None:
        if failed_with(expected_error, result.exit_code, result.stderr):
            return
        reason = (
            f": exit {result.exit_code}, {error_line(result.stderr)}" if result.exit_code else ""
        )
        raise CheckFailed(
            f"step {n} ({kind}): expected error `{expected_error}`, but it ran{reason}"
        )
    want_exit = step.get("exit") if step.get("exit") is not None else 0
    if result.exit_code != want_exit:
        reason = error_line(result.stderr)
        raise CheckFailed(f"step {n} ({kind}): exit {result.exit_code}, want {want_exit}: {reason}")
    for stream in ("stdout", "stderr"):
        if step.get(stream):
            problem = match(step[stream], getattr(result, stream))
            if problem:
                raise CheckFailed(f"step {n} ({kind}) {stream}: {problem}")


def failed_with(error: str, exit_code: int, stderr: str) -> bool:
    """Whether a step that ran failed with the documented ``error``. Guest code and scripts report
    errors as a nonzero exit with the code on stderr (a JS error's ``code``, a Python exception's
    message, an install error's ``(code)``); an unknown command is bash's exit 127."""
    if exit_code == 0:
        return False
    if error == "command_not_found":
        return exit_code == 127 and "command not found" in stderr
    return re.search(rf"\b{re.escape(error)}\b", stderr) is not None


def error_line(stderr: str) -> str:
    """The line that names the error: Python's last traceback line, else the first line that isn't
    a stack frame."""
    lines = [line.strip() for line in stderr.strip().splitlines() if line.strip()]
    if lines and lines[0].startswith("Traceback"):
        return lines[-1]
    return next((line for line in lines if not line.startswith("at ")), "")


def excerpt(name: str, text: str) -> str:
    text = text if len(text) <= OUTPUT_EXCERPT else text[:OUTPUT_EXCERPT] + "…"
    return f"{name}:\n" + "\n".join(f"  │ {line}" for line in text.rstrip("\n").splitlines())


# Checks.


def match(spec: dict[str, Any], text: str) -> str | None:
    if spec.get("equals") is not None and text != spec["equals"]:
        return f"is {text!r}, want {spec['equals']!r}"
    for needle in spec.get("contains") or []:
        if needle not in text:
            return f"doesn't contain {needle!r}"
    for needle in spec.get("not_contains") or []:
        if needle in text:
            return f"contains {needle!r}"
    if spec.get("json") is not None:
        try:
            value = json.loads(text)
        except ValueError:
            return "isn't JSON"
        if not subset(spec["json"], value):
            return f"JSON {json.dumps(value)} doesn't contain {json.dumps(spec['json'])}"
    return None


def subset(want: Any, got: Any) -> bool:
    if isinstance(want, dict):
        return isinstance(got, dict) and all(
            k in got and subset(v, got[k]) for k, v in want.items()
        )
    if isinstance(want, list):
        return (
            isinstance(got, list)
            and len(want) == len(got)
            and all(subset(w, g) for w, g in zip(want, got, strict=True))
        )
    if isinstance(want, (int, float)) and isinstance(got, (int, float)):
        return abs(want - got) < 1e-9
    return bool(want == got)


def check_output(spec: dict[str, Any], data: bytes) -> None:
    path, kind = spec["path"], spec["kind"]

    def fail(message: str) -> CheckFailed:
        return CheckFailed(f"output {path} ({kind}): {message}")

    try:
        readers[kind](spec, data, fail)
    except CheckFailed:
        raise
    except Exception as e:  # A reader rejecting the file is a failed check, with its reason.
        raise fail(f"unreadable: {type(e).__name__}: {e}") from e


def want_text(spec: dict[str, Any], text: str, fail: Any) -> None:
    for needle in spec.get("text") or []:
        if needle not in text:
            raise fail(f"text doesn't contain {needle!r}")


def check_count(name: str, got: int, want: int | None, fail: Any, *, minimum: bool = False) -> None:
    if want is None:
        return
    if (got < want) if minimum else (got != want):
        raise fail(f"{got} {name}, want {'at least ' if minimum else ''}{want}")


def zip_count(data: bytes, pattern: str) -> int:
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        return sum(1 for name in z.namelist() if re.fullmatch(pattern, name))


def read_plain(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    want_text(spec, data.decode(), fail)


def read_json(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    text = data.decode()
    want_text(spec, text, fail)
    if spec.get("json") is not None and not subset(spec["json"], json.loads(text)):
        raise fail(f"doesn't contain {json.dumps(spec['json'])}")


def read_csv(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    text = data.decode()
    want_text(spec, text, fail)
    rows = list(csv.reader(io.StringIO(text)))
    if spec.get("columns") and (not rows or rows[0] != spec["columns"]):
        raise fail(f"columns {rows[0] if rows else []}, want {spec['columns']}")
    check_count("rows", max(len(rows) - 1, 0), spec.get("rows"), fail)


def read_png(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    if data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        raise fail("not a PNG")
    width, height = int.from_bytes(data[16:20], "big"), int.from_bytes(data[20:24], "big")
    check_count("px wide", width, spec.get("width"), fail)
    check_count("px high", height, spec.get("height"), fail)


def read_pdf(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    from pypdf import PdfReader

    reader = PdfReader(io.BytesIO(data))
    check_count("pages", len(reader.pages), spec.get("pages"), fail)
    want_text(spec, "\n".join(page.extract_text() for page in reader.pages), fail)
    images = sum(len(page.images) for page in reader.pages) if spec.get("images") else 0
    check_count("images", images, spec.get("images"), fail, minimum=True)


def read_xlsx(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    from openpyxl import load_workbook

    formulas = load_workbook(io.BytesIO(data))
    values = load_workbook(io.BytesIO(data), data_only=True)
    for sheet in spec.get("sheets") or []:
        if sheet not in formulas.sheetnames:
            raise fail(f"no sheet {sheet!r} (has {formulas.sheetnames})")

    def cell(book: Any, ref: str) -> Any:
        sheet, _, coord = ref.rpartition("!")
        if sheet not in book.sheetnames:
            raise fail(f"no sheet {sheet!r} for {ref}")
        return book[sheet][coord].value

    for ref, want in (spec.get("cells") or {}).items():
        got = cell(values, ref)
        if got is None and isinstance(cell(formulas, ref), str):
            raise fail(f"{ref} is a formula without a cached value")
        if not subset(want, got):
            raise fail(f"{ref} is {got!r}, want {want!r}")
    for ref, want in (spec.get("formulas") or {}).items():
        got = cell(formulas, ref)
        if got != want:
            raise fail(f"{ref} formula is {got!r}, want {want!r}")
    text = "\n".join(
        str(v)
        for ws in values.worksheets
        for row in ws.iter_rows(values_only=True)
        for v in row
        if v is not None
    )
    want_text(spec, text, fail)
    check_count(
        "charts",
        zip_count(data, r"xl/charts/chart\d+\.xml"),
        spec.get("charts"),
        fail,
        minimum=True,
    )
    check_count("images", zip_count(data, r"xl/media/.+"), spec.get("images"), fail, minimum=True)


def read_pptx(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    from pptx import Presentation

    deck = Presentation(io.BytesIO(data))
    check_count("slides", len(deck.slides), spec.get("slides"), fail)
    parts: list[str] = []
    for slide in deck.slides:
        shape: Any  # python-pptx types shapes as BaseShape; the `has_*` checks narrow them.
        for shape in slide.shapes:
            if shape.has_text_frame:
                parts.append(shape.text_frame.text)
            if shape.has_table:
                for row in shape.table.rows:
                    parts.extend(c.text for c in row.cells)
            if shape.has_chart:
                chart = shape.chart
                if chart.has_title:
                    parts.append(chart.chart_title.text_frame.text)
    want_text(spec, "\n".join(parts), fail)
    check_count(
        "charts",
        zip_count(data, r"ppt/charts/chart\d+\.xml"),
        spec.get("charts"),
        fail,
        minimum=True,
    )
    check_count("images", zip_count(data, r"ppt/media/.+"), spec.get("images"), fail, minimum=True)


def read_docx(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    from docx import Document

    doc = Document(io.BytesIO(data))
    parts = [p.text for p in doc.paragraphs]
    for t in doc.tables:
        for row in t.rows:
            parts.extend(c.text for c in row.cells)
    want_text(spec, "\n".join(parts), fail)
    check_count("images", zip_count(data, r"word/media/.+"), spec.get("images"), fail, minimum=True)


def read_zip(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        names = z.namelist()
    for name in spec.get("entries") or []:
        if name not in names:
            raise fail(f"no entry {name!r} (has {names})")


def read_tar(spec: dict[str, Any], data: bytes, fail: Any) -> None:
    with tarfile.open(fileobj=io.BytesIO(data)) as t:
        names = t.getnames()
    for name in spec.get("entries") or []:
        if name not in names:
            raise fail(f"no entry {name!r} (has {names})")


readers = {
    "text": read_plain,
    "html": read_plain,
    "svg": read_plain,
    "json": read_json,
    "csv": read_csv,
    "png": read_png,
    "pdf": read_pdf,
    "xlsx": read_xlsx,
    "pptx": read_pptx,
    "docx": read_docx,
    "zip": read_zip,
    "tar": read_tar,
}


# Reporting.


def verdict(workload: dict[str, Any], outcome: Outcome) -> tuple[str, ui.Style, bool]:
    """The result cell, its style, and whether it fails the run."""
    expect = workload["expect"]
    if outcome.status == "blocked":
        return ("blocked", ui.yellow, True) if expect == "supported" else ("blocked", ui.dim, False)
    if expect == "supported":
        return ("✓ pass", ui.green, False) if outcome.status == "pass" else ("✗ fail", ui.red, True)
    if "gap" in expect:
        if outcome.status == "pass":
            return ("passes: mark supported?", ui.yellow, False)
        return ("still a gap", ui.dim, False)
    if outcome.status == "pass":
        return ("✓ fails as documented", ui.green, False)
    return ("! not as documented", ui.yellow, False)


def pinned_registry() -> PinnedRegistry:
    """The localhost registry, once every file it serves is here."""
    try:
        lock = read_lock()
    except PackageError as e:
        ui.die(str(e))
    if not all(verified(a) for a in artifacts(lock)):
        ui.die("the workloads' packages aren't all here; run `pnpm workloads:fetch`")
    return PinnedRegistry(lock)


def save_used(used: dict[str, Used]) -> None:
    """Add to what earlier live runs noted."""
    before = json.loads(LIVE.read_text()) if LIVE.exists() else {}
    LIVE.parent.mkdir(exist_ok=True)
    LIVE.write_text(json.dumps({**before, **used}, indent=1, sort_keys=True) + "\n")
    ui.ok(f"package versions noted in {LIVE.relative_to(ROOT)}")


def main(argv: list[str]) -> int:
    path = None
    if "--corpus" in argv:
        at = argv.index("--corpus")
        if at + 1 == len(argv):
            ui.die(f"--corpus needs a file; usage: {USAGE}")
        path = argv[at + 1]
        argv = argv[:at] + argv[at + 2 :]
    flags = {a for a in argv if a.startswith("--")}
    unknown = flags - {"--all", "--live", "--verbose"}
    if unknown:
        ui.die(f"unknown option {sorted(unknown)[0]}; usage: {USAGE}")
    live = "--live" in flags
    if "--all" in flags and not live:
        ui.die("--all needs --live: only the supported workloads' packages are pinned")
    filters = [a for a in argv if not a.startswith("--")]
    corpus = load(filters, path)
    if "--all" not in flags:
        corpus = [w for w in corpus if w["expect"] == "supported"]
    if not corpus:
        ui.die("no workloads match")

    options = host_options()
    registry = None if live else pinned_registry()
    if registry:
        pinned: Any = {"registries": registry.registries}
        options["packages"] = pinned
    source = "live registries" if live else "pinned packages"
    ui.heading(f"Workloads · {len(corpus)} through the Python API, {source}")
    if "isolation" in options:
        ui.warn(f'no OS lockdown on {sys.platform}: running with isolation.minimum = "process"')

    rows: list[list[ui.Cell]] = [["Workload", "Expect", "Result", "Time", "Detail"]]
    failures: list[tuple[dict[str, Any], Outcome]] = []
    used: dict[str, Used] = {}
    with registry or nullcontext():
        for workload in corpus:
            if registry:
                registry.misses.clear()
            outcome = run(workload, options, note_used=live)
            if registry and registry.misses and outcome.status == "fail":
                outcome.log.append("not pinned: " + ", ".join(registry.misses))
            if outcome.used and outcome.status == "pass":
                used[workload["id"]] = outcome.used
            text, style, fails = verdict(workload, outcome)
            seconds = f"{outcome.seconds:.1f}s"
            print(f"  {workload['id']}  {style(text)}  {ui.dim(seconds)}", flush=True)
            detail = outcome.detail if len(outcome.detail) <= 70 else outcome.detail[:69] + "…"
            rows.append(
                [
                    workload["id"],
                    expectation(workload),
                    (text, style),
                    seconds,
                    (detail, ui.dim),
                ]
            )
            if fails or ("--verbose" in flags and outcome.status == "fail"):
                failures.append((workload, outcome))
    if live:
        save_used(used)

    ui.heading("Results")
    ui.table(rows, right=[3])
    gating = [w for w, o in failures if verdict(w, o)[2]]
    for workload, outcome in failures:
        ui.heading(f"{workload['id']}: {outcome.status}")
        print(outcome.detail)
        for entry in outcome.log:
            print(ui.dim(entry))

    supported = [w for w in corpus if w["expect"] == "supported"]
    if gating:
        ui.error(f"{len(gating)} of {len(supported)} supported workloads didn't pass")
        return 1
    if supported:
        ui.ok(f"all {len(supported)} supported workloads pass")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
