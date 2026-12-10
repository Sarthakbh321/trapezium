from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal, TypedDict, cast

from trapezium import _native
from trapezium._config import ConfigError, ConfigErrorCode
from trapezium._config_types import Config, SandboxErrorCode, SandboxOptions

if TYPE_CHECKING:
    from types import TracebackType

    from typing_extensions import Self, Unpack

#: The package directory, where the runtime (``runtime/trapezium-worker``, ``runtime/pyodide/``)
#: lives.
_PACKAGE_DIR = str(Path(__file__).resolve().parent)

#: A guest language.
Language = Literal["python", "javascript", "typescript"]

#: File or directory.
FileKind = Literal["file", "directory"]


class SandboxError(Exception):
    """A failed sandbox operation. ``code`` is stable; the message is for people."""

    code: SandboxErrorCode
    #: The sandbox path or configuration key it's about. Empty when it isn't about one.
    path: str

    def __init__(self, code: SandboxErrorCode, path: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.path = path


@dataclass(frozen=True)
class RunResult:
    """The outcome of running code. Errors in the code are a nonzero ``exit_code``, with the error
    on ``stderr``."""

    stdout: str
    stderr: str
    exit_code: int
    duration_ms: int


@dataclass(frozen=True)
class FileInfo:
    """What :meth:`SandboxFs.stat` reports."""

    kind: FileKind
    #: Bytes; 0 for directories.
    size: int
    #: Last modification, in milliseconds since the Unix epoch.
    modified_ms: int


@dataclass(frozen=True)
class DirEntry:
    """One entry of :meth:`SandboxFs.list`."""

    name: str
    kind: FileKind
    size: int


@dataclass(frozen=True)
class InstalledPackage:
    """A package :meth:`Sandbox.install` wrote."""

    ecosystem: Literal["npm", "pypi", "pyodide"]
    name: str
    version: str


class Lockdown(TypedDict):
    """The OS lockdown applied to the sandbox's worker process."""

    #: ``linux``, ``macos``, ``windows``, ...
    platform: str
    #: No new privileges (Linux ``PR_SET_NO_NEW_PRIVS``).
    no_new_privs: bool
    #: The syscall allowlist is installed (seccomp-bpf on Linux).
    syscall_filter: bool
    #: Landlock (Linux): ``full``, ``partial``, ``unsupported``, or ``off`` elsewhere.
    landlock: str
    #: Resource limits are applied.
    rlimits: bool
    #: The worker exits when its parent dies.
    parent_death: bool


class Info(TypedDict):
    """What :meth:`Sandbox.info` returns."""

    config: Config
    lockdown: Lockdown


def _unwrap(envelope: str) -> Any:
    result = json.loads(envelope)
    if "error" in result:
        error = result["error"]
        if error["kind"] == "config":
            raise ConfigError(
                cast("ConfigErrorCode", error["code"]), error["path"], error["message"]
            )
        raise SandboxError(cast("SandboxErrorCode", error["code"]), error["path"], error["message"])
    return result["ok"]


class _Handle:
    def __init__(self, native: _native.NativeSandbox) -> None:
        self._native = native

    def call(self, op: str, args: dict[str, Any] | None = None, data: bytes = b"") -> Any:
        return self.call_data(op, args, data)[0]

    def call_data(
        self, op: str, args: dict[str, Any] | None = None, data: bytes = b""
    ) -> tuple[Any, bytes]:
        envelope, out = self._native.call(op, json.dumps(args or {}), data)
        return _unwrap(envelope), out


class Sandbox:
    """A sandbox: a virtual filesystem, and Python and JavaScript/TypeScript that can only see it.

    Options are keyword arguments merged over the defaults (and ``preset``). Invalid options raise
    :class:`ConfigError`; ones this host can't honour raise :class:`SandboxError`. ::

        with Sandbox() as sb:
            sb.fs.write("data.csv", "a,b\\n1,2\\n")
            print(sb.run_python("print(open('data.csv').read())").stdout)

    Calls block until done and release the GIL meanwhile; a sandbox can be shared between threads
    (calls run one at a time).
    """

    #: Files in and out. Relative paths are relative to the working directory (``/workspace``).
    fs: SandboxFs

    def __init__(self, **options: Unpack[SandboxOptions]) -> None:
        native = _native.NativeSandbox()
        _unwrap(native.open(json.dumps(options), _PACKAGE_DIR))
        self._handle = _Handle(native)
        self.fs = SandboxFs(self._handle)

    def run(self, language: Language, code: str) -> RunResult:
        """Run code in ``language`` and wait for it, and everything it scheduled, to finish."""
        return RunResult(**self._handle.call("run", {"language": language, "code": code}))

    def run_python(self, code: str) -> RunResult:
        """Run Python. Names persist between runs, like a notebook; top-level ``await`` works."""
        return self.run("python", code)

    def run_js(self, code: str) -> RunResult:
        """Run JavaScript as an ES module in the working directory (imports and top-level
        ``await`` work)."""
        return self.run("javascript", code)

    def run_ts(self, code: str) -> RunResult:
        """Run TypeScript (types are stripped, not checked) as an ES module in the working
        directory."""
        return self.run("typescript", code)

    def shell(self, script: str) -> RunResult:
        """Run a bash script in the working directory (``grep``, ``sed``, ``awk``, ``jq``,
        pipes...). Runs in the sandbox, over its files. The working directory, variables and
        functions carry over to the next call; ``python`` runs in the sandbox's Python and
        ``pip install`` / ``npm install`` work like :meth:`install`."""
        return RunResult(**self._handle.call("shell", {"script": script}))

    def install(
        self, *, npm: list[str] | None = None, pypi: list[str] | None = None
    ) -> list[InstalledPackage]:
        """Install packages with their dependencies: npm packages into
        ``/workspace/node_modules``, Python packages from Pyodide's own builds (numpy, pandas,
        ...) or, for pure-Python ones, PyPI. Runs on the host and checks every file's hash;
        install scripts never run. Packages already installed in a version that satisfies the
        request are left alone and not returned."""
        done = self._handle.call("install", {"npm": npm or [], "pypi": pypi or []})
        return [InstalledPackage(**p) for p in done]

    def info(self) -> Info:
        """The resolved configuration and the OS lockdown in effect."""
        return cast("Info", self._handle.call("info"))

    def close(self) -> None:
        """Stop the sandbox. Later calls raise a ``closed`` :class:`SandboxError`. Closing twice
        is fine."""
        self._handle.call("close")

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        self.close()


class SandboxFs:
    """The sandbox filesystem, from the host. Quotas apply; guest policy doesn't."""

    def __init__(self, handle: _Handle) -> None:
        self._handle = handle

    def read(self, path: str) -> bytes:
        """The bytes of a file."""
        return self._handle.call_data("fs.read", {"path": path})[1]

    def read_text(self, path: str) -> str:
        """A file's contents as UTF-8 text."""
        return self.read(path).decode()

    def write(self, path: str, data: str | bytes) -> None:
        """Write a file (text as UTF-8), replacing it and creating missing parent directories."""
        payload = data.encode() if isinstance(data, str) else data
        self._handle.call("fs.write", {"path": path}, payload)

    def list(self, path: str = ".") -> list[DirEntry]:
        """A directory's entries, sorted by name."""
        return [DirEntry(**e) for e in self._handle.call("fs.list", {"path": path})]

    def stat(self, path: str) -> FileInfo:
        """What is at ``path``. Raises a ``not_found`` :class:`SandboxError` if nothing is."""
        return FileInfo(**self._handle.call("fs.stat", {"path": path}))

    def exists(self, path: str) -> bool:
        """Whether anything is at ``path``."""
        return bool(self._handle.call("fs.exists", {"path": path}))

    def mkdir(self, path: str) -> None:
        """Create a directory and any missing parents. An existing directory is fine."""
        self._handle.call("fs.mkdir", {"path": path})

    def remove(self, path: str, *, recursive: bool = False) -> None:
        """Remove a file or an empty directory; with ``recursive``, a directory and everything
        in it."""
        self._handle.call("fs.remove", {"path": path, "recursive": recursive})

    def rename(self, src: str, dst: str) -> None:
        """Move a file or directory, replacing a file at ``dst``."""
        self._handle.call("fs.rename", {"from": src, "to": dst})
