"""The workloads' pinned registry: a sandbox installs from it, and only what is pinned."""

import base64
import hashlib
import importlib.util
import io
import json
import sys
import tarfile
import zipfile
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from trapezium import Sandbox, SandboxError, SandboxOptions

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from lib.packages import Lock, PackageError, PinnedRegistry, artifacts, fetch, verified

SCRIPTS = Path(__file__).resolve().parent.parent
HOST: SandboxOptions = (
    {} if sys.platform in ("linux", "darwin") else {"isolation": {"minimum": "process"}}
)


def tarball(name: str, version: str) -> bytes:
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as tar:
        manifest = json.dumps({"name": name, "version": version, "main": "index.js"})
        for path, text in {
            "package/package.json": manifest,
            "package/index.js": f"module.exports = {version!r};",
        }.items():
            info = tarfile.TarInfo(path)
            info.size = len(text)
            tar.addfile(info, io.BytesIO(text.encode()))
    return out.getvalue()


def wheel(name: str, version: str) -> bytes:
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        info = f"{name}-{version}.dist-info"
        z.writestr(f"{name}.py", "")
        z.writestr(f"{info}/METADATA", f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")
        z.writestr(f"{info}/WHEEL", "Wheel-Version: 1.0\n")
        z.writestr(f"{info}/RECORD", "")
    return out.getvalue()


@pytest.fixture
def pinned(tmp_path: Path) -> tuple[Lock, Path]:
    """`@demo/app` needs `demo-lib`; both and the wheel `demo_py` are served from files."""
    source, files = tmp_path / "upstream", tmp_path / "files"
    source.mkdir()

    def put(file: str, data: bytes) -> str:
        (source / file).write_bytes(data)
        return (source / file).as_uri()

    def npm(name: str, version: str, **extra: Any) -> dict[str, Any]:
        data = tarball(name, version)
        digest = base64.b64encode(hashlib.sha512(data).digest()).decode()
        url = put(f"{name.replace('/', '-')}-{version}.tgz", data)
        return {"tarball": url, "integrity": f"sha512-{digest}", **extra}

    data = wheel("demo_py", "2.0")
    lock: Lock = {
        "pyodide_version": "0",
        "workloads": {},
        "npm": {
            "@demo/app": {
                "latest": "1.0.0",
                "versions": {
                    "1.0.0": npm(
                        "@demo/app",
                        "1.0.0",
                        dependencies={"demo-lib": "^1.0.0"},
                        optionalDependencies={"not-pinned": "1.0.0"},
                    )
                },
            },
            "demo-lib": {
                "latest": "2.0.0",
                "versions": {v: npm("demo-lib", v) for v in ("1.1.0", "1.2.0", "2.0.0")},
            },
        },
        "pypi": {
            "demo-py": [
                {
                    "filename": "demo_py-2.0-py3-none-any.whl",
                    "url": put("demo_py-2.0-py3-none-any.whl", data),
                    "sha256": hashlib.sha256(data).hexdigest(),
                    "requires_python": ">=3.9",
                }
            ]
        },
        "pyodide": [],
    }
    return lock, files


@pytest.fixture
def registry(pinned: tuple[Lock, Path]) -> Iterator[PinnedRegistry]:
    lock, files = pinned
    fetch(lock, files)
    with PinnedRegistry(lock, files) as serving:
        yield serving


def test_installs_what_is_pinned(registry: PinnedRegistry) -> None:
    options: Any = {"registries": registry.registries}
    with Sandbox(**{**HOST, "packages": options}) as sb:
        installed = sb.install(npm=["@demo/app"], pypi=["Demo.Py"])
        assert sorted((p.ecosystem, p.name, p.version) for p in installed) == [
            ("npm", "@demo/app", "1.0.0"),
            ("npm", "demo-lib", "1.2.0"),
            ("pypi", "demo-py", "2.0"),
        ]
        # The platform dependency nobody pinned is left out, and noted.
        assert registry.misses == ["/npm/not-pinned"]
        result = sb.run_js("import v from 'demo-lib'; console.log(v)")
        assert (result.stdout, result.stderr) == ("1.2.0\n", "")


def test_anything_else_is_not_found(registry: PinnedRegistry) -> None:
    options: Any = {"registries": registry.registries}
    with Sandbox(**{**HOST, "packages": options}) as sb:
        with pytest.raises(SandboxError):
            sb.install(npm=["left-pad"])
        with pytest.raises(SandboxError):
            sb.install(pypi=["not-pinned-either"])
    assert registry.misses == ["/npm/left-pad", "/pypi/not-pinned-either/"]
    # A file is served by its hash only: no path leaves the directory.
    assert registry.respond("/files/../upstream/demo-lib-1.1.0.tgz") is None
    assert registry.respond("/pyodide/numpy.whl") is None


def test_fetch_downloads_once_and_prunes(pinned: tuple[Lock, Path]) -> None:
    lock, files = pinned
    assert fetch(lock, files) == (5, 5)
    (files / "sha256-stale").write_bytes(b"")
    assert fetch(lock, files) == (0, 5)
    assert len(list(files.iterdir())) == 5
    assert all(verified(a, files) for a in artifacts(lock))


def test_fetch_refuses_a_file_that_changed(pinned: tuple[Lock, Path]) -> None:
    lock, files = pinned
    lock["pypi"]["demo-py"][0]["sha256"] = "0" * 64
    with pytest.raises(PackageError, match="doesn't match the lock"):
        fetch(lock, files)


def test_a_live_run_notes_every_version() -> None:
    spec = importlib.util.spec_from_file_location("runner", SCRIPTS / "run-workloads.py")
    assert spec is not None
    assert spec.loader is not None
    runner = importlib.util.module_from_spec(spec)
    sys.modules["runner"] = runner  # dataclasses look their module up
    spec.loader.exec_module(runner)
    workload: Any = {"packages": {"npm": [], "pypi": []}, "steps": [{"sh": "npm install"}]}
    with Sandbox(**HOST) as sb:
        for path, name, version in [
            ("app/node_modules/a", "a", "1.0.0"),
            ("app/node_modules/a/node_modules/b", "b", "1.0.0"),
            ("app/node_modules/@s/c", "@s/c", "2.0.0"),
            ("node_modules/b", "b", "3.0.0"),
        ]:
            manifest = json.dumps({"name": name, "version": version})
            sb.fs.write(f"{path}/package.json", manifest)
        sb.fs.write("node_modules/.bin/b", "")
        sb.fs.write(f"{runner.SITE_PACKAGES}/demo_py-2.0.dist-info/METADATA", "")
        assert runner.packages_in(sb, workload) == {
            "npm": ["@s/c@2.0.0", "a@1.0.0", "b@1.0.0", "b@3.0.0"],
            "pypi": ["demo_py==2.0"],
            "pyodide": [],
        }
