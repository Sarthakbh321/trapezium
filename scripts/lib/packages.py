"""The workloads' packages, pinned: the lock file, its files, and a registry serving them.

``tests/workloads/packages.lock.json`` holds the registry metadata of every package version the
supported workloads use, trimmed to what the installer reads, and the hash of every file. The files
are kept in ``target/workload-packages/``, named by hash. `PinnedRegistry` serves both on
localhost, so a run installs the same packages every time and needs no network.
"""

from __future__ import annotations

import base64
import hashlib
import json
import re
import time
import urllib.error
import urllib.request
from collections.abc import Iterator, Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from typing import Any, TypedDict
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parent.parent.parent
LOCK = ROOT / "tests" / "workloads" / "packages.lock.json"
FILES = ROOT / "target" / "workload-packages"

NPM = "https://registry.npmjs.org"
PYPI = "https://pypi.org/simple"
PYODIDE = "https://cdn.jsdelivr.net/pyodide/v{version}/full/{file}"
SIMPLE_JSON = "application/vnd.pypi.simple.v1+json"
USER_AGENT = "trapezium-workloads"
DOWNLOADS = 12
ATTEMPTS = 3
# What the installer reads from an npm manifest (crates/pkg/src/npm.rs), besides `dist`.
NPM_FIELDS = ("dependencies", "optionalDependencies", "os", "cpu", "libc")


class Used(TypedDict):
    """The packages one workload ended up with: ``name@version``, ``name==version``, names."""

    npm: list[str]
    pypi: list[str]
    pyodide: list[str]


class NpmPackage(TypedDict):
    latest: str
    # Version → its manifest: some of NPM_FIELDS, `tarball` and `integrity`.
    versions: dict[str, dict[str, Any]]


class PythonFile(TypedDict):
    filename: str
    url: str
    sha256: str
    requires_python: str | None


class Lock(TypedDict):
    pyodide_version: str
    workloads: dict[str, Used]
    npm: dict[str, NpmPackage]
    pypi: dict[str, list[PythonFile]]
    pyodide: list[PythonFile]


class PackageError(Exception):
    """A package couldn't be pinned, downloaded or verified."""


@dataclass(frozen=True)
class Artifact:
    """A file to download, with the hash it must have."""

    url: str
    algorithm: str  # "sha256" or "sha512"
    digest: str  # lowercase hex

    @property
    def key(self) -> str:
        return f"{self.algorithm}-{self.digest}"


def normalize(name: str) -> str:
    """A Python package name in PEP 503 normal form."""
    return re.sub(r"[-_.]+", "-", name).lower()


def npm_artifact(manifest: Mapping[str, Any]) -> Artifact:
    algorithm, _, encoded = str(manifest["integrity"]).partition("-")
    if algorithm != "sha512":
        raise PackageError(f"{manifest['tarball']}: no sha512 integrity")
    return Artifact(manifest["tarball"], algorithm, base64.b64decode(encoded).hex())


def python_artifact(file: PythonFile) -> Artifact:
    return Artifact(file["url"], "sha256", file["sha256"])


def artifacts(lock: Lock) -> Iterator[Artifact]:
    for package in lock["npm"].values():
        yield from (npm_artifact(m) for m in package["versions"].values())
    for files in lock["pypi"].values():
        yield from map(python_artifact, files)
    yield from map(python_artifact, lock["pyodide"])


def read_lock(path: Path = LOCK) -> Lock:
    if not path.exists():
        raise PackageError(f"there is no {path.name}; make one with `pnpm workloads:lock`")
    lock: Lock = json.loads(path.read_text())
    return lock


def write_lock(lock: Lock, path: Path = LOCK) -> None:
    path.write_text(json.dumps(lock, indent=1, sort_keys=True, ensure_ascii=False) + "\n")


# Files.


def http_get(url: str, accept: str = "*/*") -> bytes:
    """``GET url``, trying again when the server or the connection fails."""
    request = urllib.request.Request(url, headers={"Accept": accept, "User-Agent": USER_AGENT})
    for attempt in range(1, ATTEMPTS + 1):
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return response.read()
        except urllib.error.HTTPError as e:
            refused = 400 <= e.code < 500 and e.code != 429
            if attempt == ATTEMPTS or refused:
                raise PackageError(f"{url}: {e}") from e
        except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
            if attempt == ATTEMPTS:
                raise PackageError(f"{url}: {e}") from e
        time.sleep(attempt * 2)
    raise AssertionError("unreachable")


def verified(artifact: Artifact, files: Path = FILES) -> bool:
    path = files / artifact.key
    return (
        path.exists()
        and hashlib.new(artifact.algorithm, path.read_bytes()).hexdigest() == artifact.digest
    )


def fetch(lock: Lock, files: Path = FILES) -> tuple[int, int]:
    """Download the lock's files that aren't here yet, check every hash, and drop files the lock no
    longer names. Returns how many were downloaded, and how many there are."""
    files.mkdir(parents=True, exist_ok=True)
    wanted = {a.key: a for a in artifacts(lock)}
    for path in files.iterdir():
        if path.name not in wanted:
            path.unlink()

    def download(artifact: Artifact) -> bool:
        if verified(artifact, files):
            return False
        data = http_get(artifact.url)
        if hashlib.new(artifact.algorithm, data).hexdigest() != artifact.digest:
            raise PackageError(f"{artifact.url}: the {artifact.algorithm} doesn't match the lock")
        part = files / f"{artifact.key}.part"
        part.write_bytes(data)
        part.replace(files / artifact.key)
        return True

    with ThreadPoolExecutor(DOWNLOADS) as pool:
        downloaded = sum(pool.map(download, wanted.values()))
    return downloaded, len(wanted)


# Serving.


class PinnedRegistry:
    """npm, PyPI and Pyodide's package index on localhost, serving only what the lock pins."""

    def __init__(self, lock: Lock, files: Path = FILES) -> None:
        self.lock = lock
        self.files = files
        # What was asked for and isn't pinned. An optional dependency for another platform is
        # normal here; for a failed install it names what the lock lacks.
        self.misses: list[str] = []
        self.hosted = {normalize(name): name for name in lock["pypi"]}
        self.pyodide = {f["filename"]: python_artifact(f).key for f in lock["pyodide"]}
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), _handler(self))
        self.base = f"http://127.0.0.1:{self.server.server_port}"
        self.thread = Thread(target=self.server.serve_forever, daemon=True)

    @property
    def registries(self) -> dict[str, str]:
        """The sandbox's `packages.registries`."""
        return {
            "npm": f"{self.base}/npm",
            "pypi": f"{self.base}/pypi",
            "pyodide": f"{self.base}/pyodide/",
        }

    def __enter__(self) -> PinnedRegistry:
        self.thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    def respond(self, path: str) -> bytes | None:
        """The body for ``path``, or ``None`` for a 404."""
        kind, _, rest = unquote(path.lstrip("/")).partition("/")
        if kind == "npm":
            return self.npm_document(rest)
        if kind == "pypi":
            return self.project_page(rest.strip("/"))
        if kind == "pyodide":
            return self.file(self.pyodide.get(rest, ""))
        if kind == "files":
            return self.file(rest)
        return None

    def file(self, key: str) -> bytes | None:
        path = self.files / key
        known = re.fullmatch(r"sha(256|512)-[0-9a-f]+", key)
        return path.read_bytes() if known and path.exists() else None

    def npm_document(self, name: str) -> bytes | None:
        package = self.lock["npm"].get(name)
        if package is None:
            return None
        versions = {
            version: {
                **{k: manifest[k] for k in NPM_FIELDS if k in manifest},
                "name": name,
                "version": version,
                "dist": {
                    "tarball": f"{self.base}/files/{npm_artifact(manifest).key}",
                    "integrity": manifest["integrity"],
                },
            }
            for version, manifest in package["versions"].items()
        }
        latest = {"latest": package["latest"]}
        return json.dumps({"name": name, "dist-tags": latest, "versions": versions}).encode()

    def project_page(self, name: str) -> bytes | None:
        hosted = self.hosted.get(normalize(name))
        if hosted is None:
            return None
        files = [
            {
                "filename": f["filename"],
                "url": f"{self.base}/files/{python_artifact(f).key}",
                "hashes": {"sha256": f["sha256"]},
                "requires-python": f["requires_python"],
            }
            for f in self.lock["pypi"][hosted]
        ]
        return json.dumps({"name": name, "meta": {"api-version": "1.1"}, "files": files}).encode()


def _handler(registry: PinnedRegistry) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_GET(self) -> None:
            body = registry.respond(self.path)
            if body is None:
                registry.misses.append(unquote(self.path))
            self.send_response(404 if body is None else 200)
            self.send_header("Content-Length", str(len(body or b"")))
            self.end_headers()
            self.wfile.write(body or b"")

        def log_message(self, format: str, *args: object) -> None:
            """Quiet: the runner reports what matters."""

    return Handler


# Pinning.


def make_lock(used: dict[str, Used], pyodide_dir: Path) -> Lock:
    """A lock for the packages each workload used, with metadata from the live registries."""
    pyodide_lock = json.loads((pyodide_dir / "pyodide-lock.json").read_text())
    version = pyodide_dir.resolve().name
    npm = sorted({spec for u in used.values() for spec in u["npm"]})
    pypi = sorted({spec for u in used.values() for spec in u["pypi"]})
    with ThreadPoolExecutor(DOWNLOADS) as pool:
        manifests = list(pool.map(_npm_manifest, npm))
        tags = dict(pool.map(_npm_latest, sorted({name for name, _, _ in manifests})))
        wheels = list(pool.map(_wheels, pypi))

    packages: dict[str, NpmPackage] = {}
    for name, number, manifest in manifests:
        package = packages.setdefault(name, {"latest": "", "versions": {}})
        package["versions"][number] = manifest
    for name, package in packages.items():
        known = package["versions"]
        package["latest"] = tags[name] if tags[name] in known else max(known, key=_version_key)
    projects: dict[str, list[PythonFile]] = {}
    for name, files in wheels:
        projects.setdefault(name, []).extend(files)

    by_name = {normalize(k): p for k, p in pyodide_lock["packages"].items()}
    names = sorted({name for u in used.values() for name in u["pyodide"]})
    pyodide: list[PythonFile] = [
        {
            "filename": by_name[name]["file_name"],
            "url": PYODIDE.format(version=version, file=by_name[name]["file_name"]),
            "sha256": by_name[name]["sha256"],
            "requires_python": None,
        }
        for name in names
    ]
    return {
        "pyodide_version": version,
        "workloads": used,
        "npm": packages,
        "pypi": projects,
        "pyodide": pyodide,
    }


def _version_key(version: str) -> tuple[list[int], bool]:
    """Orders npm versions well enough to pick the newest: by number, releases after previews."""
    release, _, preview = version.partition("-")
    return [int(n) for n in re.findall(r"\d+", release)], not preview


def _npm_manifest(spec: str) -> tuple[str, str, dict[str, Any]]:
    name, _, version = spec.rpartition("@")
    manifest = json.loads(http_get(f"{NPM}/{name.replace('/', '%2f')}/{version}"))
    kept = {k: manifest[k] for k in NPM_FIELDS if manifest.get(k)}
    dist = manifest["dist"]
    return name, version, {**kept, "tarball": dist["tarball"], "integrity": dist["integrity"]}


def _npm_latest(name: str) -> tuple[str, str]:
    tags = json.loads(http_get(f"{NPM}/-/package/{name.replace('/', '%2f')}/dist-tags"))
    return name, tags["latest"]


def _wheels(spec: str) -> tuple[str, list[PythonFile]]:
    """The pure-Python wheels of one release (`pure_wheel_version` in crates/pkg/src/pypi.rs)."""
    name, _, version = spec.partition("==")
    page = json.loads(http_get(f"{PYPI}/{normalize(name)}/", SIMPLE_JSON))
    files: list[PythonFile] = [
        {
            "filename": f["filename"],
            "url": f["url"],
            "sha256": f["hashes"]["sha256"],
            "requires_python": f.get("requires-python"),
        }
        for f in page["files"]
        if f["filename"].endswith("-none-any.whl") and f["filename"].split("-")[1] == version
    ]
    if not files:
        raise PackageError(f"PyPI has no pure-Python wheel for {spec}")
    return normalize(name), files
