// Pyodide host glue: boot Pyodide as a d8-style shell, and mount VFS directories into its
// filesystem. Loaded by node.js before bootstrap.js hides `Deno`.
const {
  op_trz_fs_mkdir,
  op_trz_fs_read,
  op_trz_fs_readdir,
  op_trz_fs_rename,
  op_trz_fs_rmdir,
  op_trz_fs_stat,
  op_trz_fs_truncate,
  op_trz_fs_unlink,
  op_trz_fs_utimes,
  op_trz_fs_write,
  op_trz_http,
  op_trz_spawn,
} = globalThis.Deno.core.ops;

// Boot Pyodide from the engine's assets. Pyodide and Emscripten pick their environment from the
// globals present while they load, so for the duration:
// - `process` (our Node layer) is hidden, or they would take the Node code paths;
// - a `WorkerGlobalScope` is shown, so Emscripten gets randomness from `crypto.getRandomValues`
//   instead of the shell-mode fallback (which runs `os.system`).
export async function bootPyodide({
  moduleURL = "asset:///assets/pyodide/pyodide.mjs",
  indexURL = "/assets/pyodide/",
  ...options
} = {}) {
  const process = globalThis.process;
  delete globalThis.process;
  globalThis.WorkerGlobalScope = class WorkerGlobalScope {};
  try {
    const { loadPyodide } = await import(moduleURL);
    return await hidingWebGlobals(() => loadPyodide({ indexURL, ...options }));
  } finally {
    delete globalThis.WorkerGlobalScope;
    globalThis.process = process;
  }
}

// Globals Pyodide must not see while it loads. Emscripten loads WebAssembly with `fetch` whenever
// it exists, and Pyodide's files come from the host's asset store (`read`), never the network.
// Pyodide schedules its callbacks over a `MessageChannel` when there is one, and an open port keeps
// the event loop alive, so no later run would finish; it uses timers instead.
const HIDDEN_FROM_PYODIDE = ["fetch", "MessageChannel"];

async function hidingWebGlobals(load) {
  const saved = HIDDEN_FROM_PYODIDE.map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]);
  for (const name of HIDDEN_FROM_PYODIDE) delete globalThis[name];
  try {
    return await load();
  } finally {
    for (const [name, descriptor] of saved) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    }
  }
}

// An Emscripten filesystem whose files live in the host's VFS. `FS` and `ERRNO_CODES` come from the
// Emscripten module (`pyodide.FS`, `pyodide.ERRNO_CODES`).
//
// Paths are computed from the node's place in the tree (as NODEFS does), so renames never leave a
// stale path behind. An open file is buffered here and written back to the host when its last
// stream closes; nothing is cached once a file is closed, so changes made by JS or the host are
// seen on the next open. Writes fail with `ENOSPC` when the sandbox filesystem is full.
function vfsEmscriptenFs(FS, ERRNO_CODES, { readOnly }) {
  const errno = (e) => {
    if (e instanceof FS.ErrnoError) return e;
    const code = /^\[([A-Z_]+)\]/.exec(e?.message ?? "")?.[1];
    return new FS.ErrnoError(ERRNO_CODES[code] ?? ERRNO_CODES.EIO);
  };
  const host = (fn) => {
    try {
      return fn();
    } catch (e) {
      throw errno(e);
    }
  };
  const writable = () => {
    if (readOnly) throw new FS.ErrnoError(ERRNO_CODES.EROFS);
  };
  const DIR = readOnly ? 0o40555 : 0o40755;
  const FILE = readOnly ? 0o100444 : 0o100644;

  // The VFS path of `node`: its names up to the mount root, under the mount's `root`.
  const pathOf = (node) => {
    const names = [];
    for (; node !== node.parent; node = node.parent) names.unshift(node.name);
    const root = node.mount.opts.root ?? "/";
    if (names.length === 0) return root;
    return `${root === "/" ? "" : root}/${names.join("/")}`;
  };
  const childPath = (parent, name) => {
    const dir = pathOf(parent);
    return `${dir === "/" ? "" : dir}/${name}`;
  };

  // The file's bytes, loaded from the host on first use. `trzData` may be longer than `trzSize`.
  const load = (node) => {
    if (node.trzData === null) {
      const bytes = host(() => op_trz_fs_read(pathOf(node)));
      node.trzData = bytes;
      node.trzSize = bytes.length;
    }
    return node.trzData;
  };
  const resize = (node, size) => {
    const data = load(node);
    if (size > data.length) {
      const grown = new Uint8Array(Math.max(size, data.length * 2, 64));
      grown.set(data.subarray(0, node.trzSize));
      node.trzData = grown;
    } else if (size < node.trzSize) {
      data.fill(0, size, node.trzSize);
    }
    node.trzSize = size;
  };
  const flush = (node) => {
    if (!node.trzDirty) return;
    host(() => op_trz_fs_write(pathOf(node), node.trzData.subarray(0, node.trzSize), "truncate"));
    node.trzDirty = false;
  };
  const statOf = (node) => {
    const s = host(() => op_trz_fs_stat(pathOf(node)));
    if (s === null) throw new FS.ErrnoError(ERRNO_CODES.ENOENT);
    return s;
  };
  // An open file's size is what's buffered here; otherwise the host's.
  const sizeOf = (node) => (node.trzData !== null ? node.trzSize : statOf(node).size);

  const node_ops = {
    getattr(node) {
      const s = statOf(node);
      const size = node.trzData !== null ? node.trzSize : s.size;
      const time = new Date(s.mtime);
      return {
        dev: 1,
        ino: node.id,
        mode: node.mode,
        nlink: 1,
        uid: 0,
        gid: 0,
        rdev: 0,
        size,
        atime: time,
        mtime: time,
        ctime: time,
        blksize: 4096,
        blocks: Math.ceil(size / 4096),
      };
    },
    // Modes aren't stored. A size change truncates; `mtime` (ms) is kept.
    setattr(node, attr) {
      if (attr.mtime != null && attr.size === undefined) {
        writable();
        flush(node);
        host(() => op_trz_fs_utimes(pathOf(node), Math.max(0, Math.round(Number(attr.mtime)))));
      }
      if (attr.size === undefined) return;
      writable();
      if (node.trzData !== null) {
        resize(node, attr.size);
        node.trzDirty = true;
      } else {
        host(() => op_trz_fs_truncate(pathOf(node), attr.size));
      }
    },
    lookup(parent, name) {
      const s = host(() => op_trz_fs_stat(childPath(parent, name)));
      if (s === null) throw new FS.ErrnoError(ERRNO_CODES.ENOENT);
      return createNode(parent, name, s.is_dir);
    },
    readdir(node) {
      return [".", "..", ...host(() => op_trz_fs_readdir(pathOf(node))).map(([name]) => name)];
    },
    mknod(parent, name, mode) {
      writable();
      const p = childPath(parent, name);
      const isDir = FS.isDir(mode);
      if (isDir) host(() => op_trz_fs_mkdir(p, false));
      else if (FS.isFile(mode)) host(() => op_trz_fs_write(p, new Uint8Array(0), "truncate"));
      else throw new FS.ErrnoError(ERRNO_CODES.EPERM);
      return createNode(parent, name, isDir);
    },
    rename(oldNode, newDir, newName) {
      writable();
      flush(oldNode);
      host(() => op_trz_fs_rename(pathOf(oldNode), childPath(newDir, newName)));
      let replaced;
      try {
        replaced = FS.lookupNode(newDir, newName);
      } catch {}
      if (replaced && replaced !== oldNode) FS.hashRemoveNode(replaced);
      oldNode.name = newName;
    },
    unlink(parent, name) {
      writable();
      host(() => op_trz_fs_unlink(childPath(parent, name)));
    },
    rmdir(parent, name) {
      writable();
      host(() => op_trz_fs_rmdir(childPath(parent, name)));
    },
    symlink() {
      throw new FS.ErrnoError(ERRNO_CODES.EPERM);
    },
    readlink() {
      throw new FS.ErrnoError(ERRNO_CODES.EINVAL);
    },
  };

  const stream_ops = {
    open(stream) {
      if (FS.isDir(stream.node.mode)) return;
      load(stream.node);
      stream.node.trzOpen += 1;
    },
    close(stream) {
      const node = stream.node;
      if (FS.isDir(node.mode)) return;
      node.trzOpen -= 1;
      try {
        flush(node);
      } finally {
        if (node.trzOpen <= 0) {
          node.trzOpen = 0;
          node.trzData = null;
          node.trzDirty = false;
        }
      }
    },
    dup(stream) {
      stream.node.trzOpen += 1;
    },
    read(stream, buffer, offset, length, position) {
      const node = stream.node;
      const data = load(node);
      if (position >= node.trzSize) return 0;
      const size = Math.min(node.trzSize - position, length);
      buffer.set(data.subarray(position, position + size), offset);
      return size;
    },
    write(stream, buffer, offset, length, position) {
      writable();
      if (length === 0) return 0;
      const node = stream.node;
      if (position + length > node.trzSize) resize(node, position + length);
      node.trzData.set(buffer.subarray(offset, offset + length), position);
      node.trzDirty = true;
      return length;
    },
    // A private copy of the bytes in the wasm heap (MEMFS does the allocation); `msync` writes a
    // shared mapping back. Libraries that map files to read them (polars) need this.
    mmap(stream, length, position, prot, flags) {
      const node = stream.node;
      const contents = load(node).subarray(0, node.trzSize);
      const memfs = FS.filesystems.MEMFS.stream_ops;
      return memfs.mmap({ node: { mode: node.mode, contents } }, length, position, prot, flags);
    },
    msync(stream, buffer, offset, length) {
      stream_ops.write(stream, buffer, 0, length, offset);
      return 0;
    },
    llseek(stream, offset, whence) {
      let position = offset;
      if (whence === 1) position += stream.position;
      else if (whence === 2 && FS.isFile(stream.node.mode)) position += sizeOf(stream.node);
      if (position < 0) throw new FS.ErrnoError(ERRNO_CODES.EINVAL);
      return position;
    },
  };

  function createNode(parent, name, isDir) {
    const node = FS.createNode(parent, name, isDir ? DIR : FILE, 0);
    node.node_ops = node_ops;
    node.stream_ops = stream_ops;
    node.trzData = null;
    node.trzSize = 0;
    node.trzDirty = false;
    node.trzOpen = 0;
    return node;
  }

  return {
    mount(mount) {
      const root = mount.opts.root ?? "/";
      const s = host(() => op_trz_fs_stat(root));
      if (s === null || !s.is_dir) throw new FS.ErrnoError(ERRNO_CODES.ENOTDIR);
      return createNode(null, "/", true);
    },
  };
}

// Mount the VFS directory `root` at `mountpoint` in Pyodide's filesystem (created if needed).
// `readOnly` mounts refuse every change (`EROFS`, or `EACCES` from the mode bits).
export function mountVfs(pyodide, mountpoint, root = mountpoint, { readOnly = false } = {}) {
  const { FS, ERRNO_CODES } = pyodide;
  FS.mkdirTree(mountpoint);
  FS.mount(vfsEmscriptenFs(FS, ERRNO_CODES, { readOnly }), { root }, mountpoint);
}

// The sandbox's Python: one interpreter per worker, started on first use (`Sandbox` in the core).
// The synchronous XMLHttpRequest urllib3's Emscripten backend uses (so `requests` works): one host
// call per request, checked against the network policy. Only urllib3 gets it (RUNNER patches its
// module when it's imported); it isn't a global, as Node has none. A refusal or failure throws a
// `NetworkError`, which urllib3 raises as a connection error with the host's message.
class HostXMLHttpRequest {
  #method = "GET";
  #url = "";
  #headers = [];
  #response = null;
  responseType = "";
  timeout = 0;
  readyState = 0;
  status = 0;
  statusText = "";

  open(method, url, async = true) {
    if (async) throw new TypeError("only synchronous requests are supported");
    this.#method = String(method).toUpperCase();
    this.#url = String(url);
    this.#headers = [];
    this.readyState = 1;
  }

  setRequestHeader(name, value) {
    this.#headers.push([String(name), String(value)]);
  }

  overrideMimeType() {}

  abort() {}

  send(body) {
    let bytes = new Uint8Array(0);
    if (typeof body === "string") bytes = new TextEncoder().encode(body);
    else if (body instanceof ArrayBuffer) bytes = new Uint8Array(body);
    else if (ArrayBuffer.isView(body)) {
      bytes = new Uint8Array(body.buffer, body.byteOffset, body.byteLength).slice();
    }
    let reply;
    try {
      reply = op_trz_http(
        { method: this.#method, url: this.#url, headers: this.#headers, follow: true },
        bytes,
      );
    } catch (e) {
      const match = /^\[([a-z_]+)\] ([\s\S]*)$/.exec(e?.message ?? "");
      const message = match
        ? match[1] === "network_denied"
          ? `${match[2]} (network_denied)`
          : match[2]
        : String(e?.message ?? e);
      const err = new Error(message);
      err.name = match && /timed out$/.test(match[2]) ? "TimeoutError" : "NetworkError";
      throw err;
    }
    this.status = reply.status;
    this.statusText = reply.statusText;
    this.responseURL = reply.url;
    this.#headers = reply.headers;
    this.#response = reply.body;
    this.readyState = 4;
  }

  getAllResponseHeaders() {
    return this.#headers.map(([name, value]) => `${name}: ${value}\r\n`).join("");
  }

  getResponseHeader(name) {
    const key = String(name).toLowerCase();
    const values = this.#headers.filter(([n]) => n.toLowerCase() === key).map(([, v]) => v);
    return values.length > 0 ? values.join(", ") : null;
  }

  get response() {
    if (this.#response === null) return null;
    const b = this.#response;
    if (this.responseType === "arraybuffer") {
      return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
    }
    return this.responseText;
  }

  get responseText() {
    return this.#response === null ? "" : new TextDecoder().decode(this.#response);
  }
}

let python = null;

// Runs guest code in `__main__` (so names persist between runs, like a notebook) with top-level
// `await`, and turns the outcome into an exit code: `sys.exit(n)` gives `n`, an uncaught exception
// prints its traceback (without our frames) to stderr and gives 1.
// A process Python starts (subprocess, os.system): run to completion in a new worker by the host
// (ADR 0023). Returns { stdout, stderr, status, timedOut }, or throws why it couldn't run.
function hostSpawn(script, cwd, env, timeoutMs, stdin) {
  try {
    return op_trz_spawn(
      { script, cwd, env: env.toJs(), timeoutMs: timeoutMs ?? undefined },
      stdin ? stdin.toJs() : new Uint8Array(0),
    );
  } catch (e) {
    const match = /^\[([a-z_]+)\] ([\s\S]*)$/.exec(e?.message ?? "");
    if (match?.[1] === "not_supported") {
      throw new Error("starting a process isn't possible here (process_spawn_denied)");
    }
    throw new Error(match ? match[2] : String(e?.message ?? e));
  }
}

const RUNNER = `
import sys, traceback, __main__
from pyodide.code import eval_code_async

FILENAME = "<sandbox>"

def _exit_code(e):
    if e.code is None:
        return 0
    if isinstance(e.code, int):
        # int(): sys.exit(False) / SystemExit(warnings > 0) is 0 or 1, not a JSON boolean.
        return int(e.code)
    print(e.code, file=sys.stderr)
    return 1

async def run(code):
    try:
        await eval_code_async(code, __main__.__dict__, filename=FILENAME)
        return 0
    except SystemExit as e:
        return _exit_code(e)
    except BaseException as e:
        tb = e.__traceback__
        while tb is not None and tb.tb_frame.f_code.co_filename != FILENAME:
            tb = tb.tb_next
        traceback.print_exception(type(e), e, tb)
        return 1
    finally:
        sys.stdout.flush()
        sys.stderr.flush()

# Directories whose modules a shell command's run drops afterwards (the sandbox's own files), so
# the next \`python\` sees edits as a new process would. Installed and standard modules stay loaded.
USER_DIRS = ()

# Our own frames and runpy's are left out of tracebacks.
_HIDDEN = {"<exec>", "<frozen runpy>"}

def _print_traceback(e):
    import runpy
    tb = e.__traceback__
    while tb is not None and (
        tb.tb_frame.f_code.co_filename in _HIDDEN
        or tb.tb_frame.f_code.co_filename == runpy.__file__
    ):
        tb = tb.tb_next
    traceback.print_exception(type(e), e, tb)

# Options that change nothing here.
_IGNORED = {"-u", "-B", "-E", "-s", "-S", "-I", "-q", "-O", "-OO", "-b", "-d", "-v"}

# Python's own processes (multiprocessing, process pools) need a second interpreter sharing this
# one's objects, which the sandbox can't start: they raise the documented error, named in the
# message so it shows on stderr.
def _spawn_denied(*_args, **_kwargs):
    import errno
    raise PermissionError(errno.EPERM, "starting a Python process isn't possible in the sandbox (process_spawn_denied)")

def _deny_pool(module):
    init = module.Pool.__init__
    def __init__(self, *args, **kwargs):
        if isinstance(self, module.ThreadPool):
            return init(self, *args, **kwargs)
        self._state = module.CLOSE
        _spawn_denied()
    module.Pool.__init__ = __init__

def _deny_executor(module):
    def __init__(self, *args, **kwargs):
        _spawn_denied()
    module.ProcessPoolExecutor.__init__ = __init__

# urllib3's Emscripten backend (what \`requests\` uses in Pyodide) makes each request with a
# synchronous XMLHttpRequest: give it the host's (set on this module by startPython), and tell it
# it isn't in Node (it would refuse) or a browser's main thread.
def _host_xhr(module):
    import types
    module.js = types.SimpleNamespace(XMLHttpRequest=XMLHttpRequest)
    module.is_in_node = lambda: False
    module.is_in_browser_main_thread = lambda: False
    module.has_jspi = lambda: False

# Modules patched when first imported, to keep them off the start-up path.
_ON_IMPORT = {
    "urllib3.contrib.emscripten.fetch": _host_xhr,
    "multiprocessing.process": lambda m: setattr(m.BaseProcess, "start", _spawn_denied),
    "multiprocessing.context": lambda m: setattr(m.BaseContext, "Manager", _spawn_denied),
    "multiprocessing.pool": _deny_pool,
    "concurrent.futures.process": _deny_executor,
}

class _PatchOnImport:
    def find_spec(self, name, path=None, target=None):
        patch = _ON_IMPORT.get(name)
        if patch is None:
            return None
        import importlib.util
        sys.meta_path.remove(self)
        try:
            spec = importlib.util.find_spec(name)
        finally:
            sys.meta_path.insert(0, self)
        if spec is None or spec.loader is None:
            return spec
        spec.loader = _PatchingLoader(spec.loader, patch)
        return spec

class _PatchingLoader:
    def __init__(self, loader, patch):
        self.loader, self.patch = loader, patch

    def create_module(self, spec):
        return self.loader.create_module(spec)

    def exec_module(self, module):
        self.loader.exec_module(module)
        self.patch(module)

# subprocess and os.system run commands in the sandbox's shell: each process is run to completion
# in a new worker by the host (ADR 0023), with the commands a script has (python, node, npm, pip,
# the shell's own). Output arrives when the process ends.
def _processes():
    import errno, io, os, shlex, subprocess

    if not sys.executable:
        sys.executable = "/usr/bin/python3"

    def program(args, shell):
        if isinstance(args, (str, bytes, os.PathLike)):
            args = [args]
        args = [os.fsdecode(a) for a in args]
        if args and args[0] == sys.executable:
            args[0] = "python3"
        if shell:
            return args, " ".join(args)
        return args, shlex.join(args)

    def as_bytes(data, encoding, errors):
        if data is None:
            return b""
        if isinstance(data, str):
            return data.encode(encoding or "utf-8", errors or "strict")
        return bytes(data)

    class _Pipe(io.BytesIO):
        """A process's stdin: it runs once this is closed (or at communicate/wait)."""
        def __init__(self, proc):
            super().__init__()
            self._proc = proc

        def close(self):
            if not self.closed:
                data = self.getvalue()
                super().close()
                self._proc._run(data)

    class Popen:
        def __init__(self, args, bufsize=-1, executable=None, stdin=None, stdout=None, stderr=None,
                     preexec_fn=None, close_fds=True, shell=False, cwd=None, env=None,
                     universal_newlines=None, startupinfo=None, creationflags=0, restore_signals=True,
                     start_new_session=False, pass_fds=(), *, user=None, group=None, extra_groups=None,
                     encoding=None, errors=None, text=None, umask=-1, pipesize=-1,
                     process_group=None, _trz_timeout=None):
            self.argv, self._script = program(args, shell)
            self.args = args
            self._shell = shell
            self._cwd = os.fspath(cwd) if cwd is not None else os.getcwd()
            self._env = [(str(k), str(v)) for k, v in (os.environ if env is None else env).items()]
            self.text_mode = bool(text or universal_newlines or encoding or errors)
            self._encoding, self._errors = encoding, errors
            self._modes = (stdin, stdout, stderr)
            self._timeout = _trz_timeout
            self.pid = 0
            self.returncode = None
            self.stdin = self.stdout = self.stderr = None
            self._out = self._err = b""
            self._timed_out = False
            if stdin == subprocess.PIPE:
                self.stdin = _Pipe(self)
                if self.text_mode:
                    self.stdin = io.TextIOWrapper(self.stdin, encoding=encoding or "utf-8", errors=errors, write_through=True)
            else:
                data = b""
                if stdin not in (None, subprocess.DEVNULL) and hasattr(stdin, "read"):
                    data = as_bytes(stdin.read(), encoding, errors)
                self._run(data)

        def _decode(self, data):
            if not self.text_mode:
                return data
            text = data.decode(self._encoding or "utf-8", self._errors or "strict")
            return text.replace("\\r\\n", "\\n")

        def _run(self, data):
            if self.returncode is not None:
                return
            name = self.argv[0] if self.argv else ""
            if not self._shell and "/" in name:
                try:
                    with open(os.path.join(self._cwd, name), "rb") as f:
                        head = f.read(4)
                except OSError:
                    head = b""
                if head.startswith((b"\\x7fELF", b"\\xcf\\xfa\\xed\\xfe", b"\\xce\\xfa\\xed\\xfe", b"\\xca\\xfe\\xba\\xbe", b"MZ", b"\\x00asm")):
                    self.returncode = 255
                    raise PermissionError(errno.EPERM, f"{name} is a native program, which can't run in the sandbox (process_spawn_denied)")
            timeout_ms = None if self._timeout is None else max(1, int(self._timeout * 1000))
            r = host_spawn(self._script, self._cwd, self._env, timeout_ms, data or None)
            out, err = bytes(r.stdout.to_bytes()), bytes(r.stderr.to_bytes())
            if not self._shell and r.status == 127 and (
                f"{name}: command not found".encode() in err
                or f"{name}: No such file or directory".encode() in err
            ):
                self.returncode = 255
                raise FileNotFoundError(errno.ENOENT, "No such file or directory (command_not_found)", name)
            self._timed_out = bool(r.timedOut)
            self.returncode = -9 if self._timed_out else r.status
            _, mode_out, mode_err = self._modes
            if mode_err == subprocess.STDOUT:
                out, err = out + err, b""
            for data, mode, target, attr in ((out, mode_out, sys.stdout, "_out"), (err, mode_err, sys.stderr, "_err")):
                if mode == subprocess.PIPE:
                    setattr(self, attr, data)
                    stream = io.BytesIO(data)
                    if self.text_mode:
                        stream = io.StringIO(self._decode(data))
                    if attr == "_out":
                        self.stdout = stream
                    else:
                        self.stderr = stream
                elif mode is None:
                    if data:
                        target.write(data.decode("utf-8", "replace"))
                elif mode not in (subprocess.DEVNULL, subprocess.STDOUT) and hasattr(mode, "write"):
                    try:
                        mode.write(data)
                    except TypeError:
                        mode.write(data.decode("utf-8", "replace"))

        def communicate(self, input=None, timeout=None):
            if timeout is not None and self._timeout is None:
                self._timeout = timeout
            if self.returncode is None:
                self._run(as_bytes(input, self._encoding, self._errors))
            if self._timed_out:
                raise subprocess.TimeoutExpired(self.args, self._timeout, self._out, self._err)
            out = self._decode(self._out) if self._modes[1] == subprocess.PIPE else None
            err = self._decode(self._err) if self._modes[2] == subprocess.PIPE else None
            return out, err

        def wait(self, timeout=None):
            if self.returncode is None:
                self.communicate(timeout=timeout)
            if self._timed_out:
                raise subprocess.TimeoutExpired(self.args, self._timeout)
            return self.returncode

        def poll(self):
            return self.returncode

        def send_signal(self, sig):
            pass

        def terminate(self):
            pass

        def kill(self):
            pass

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            if self.stdin is not None and not self.stdin.closed:
                self.stdin.close()
            if self.returncode is None:
                try:
                    self.wait()
                except subprocess.TimeoutExpired:
                    pass

        def __repr__(self):
            return f"<Popen: returncode: {self.returncode} args: {self.args!r}>"

    run = subprocess.run
    def _run(*args, timeout=None, **kwargs):
        return run(*args, timeout=timeout, _trz_timeout=timeout, **kwargs)
    _run.__doc__ = run.__doc__

    def system(command):
        try:
            p = Popen(command, shell=True)
        except OSError:
            return 127 << 8
        return (p.returncode & 0xFF) << 8 if p.returncode >= 0 else 9

    subprocess.Popen = Popen
    subprocess.run = _run
    os.system = system
    for name in (
        "fork", "forkpty", "posix_spawn", "posix_spawnp",
        "execv", "execve", "execvp", "execvpe", "execl", "execle", "execlp", "execlpe",
        "spawnv", "spawnve", "spawnvp", "spawnvpe", "spawnl", "spawnle", "spawnlp", "spawnlpe",
    ):
        if hasattr(os, name):
            setattr(os, name, _spawn_denied)
    sys.meta_path.insert(0, _PatchOnImport())

_processes()

# Pyodide has no threads: starting one fails with the documented error named in the message (as
# worker_threads.Worker does in JavaScript), still a RuntimeError.
def _deny_threads():
    import threading
    start = threading.Thread.start
    def start_thread(self):
        try:
            return start(self)
        except RuntimeError as e:
            if "can't start new thread" not in str(e):
                raise
            raise RuntimeError("can't start new thread: threads aren't available in the sandbox (process_spawn_denied)") from None
    threading.Thread.start = start_thread

_deny_threads()

def run_command(request):
    """\`python ...\` from the shell: request is JSON {argv, stdin, cwd, env}. Returns the exit code."""
    import builtins, io, json, os, runpy
    req = json.loads(request)
    args = list(req["argv"][1:])
    saved = (sys.argv, sys.stdin, dict(os.environ), os.getcwd(), list(sys.path), set(sys.modules))
    try:
        os.chdir(req["cwd"])
        os.environ.clear()
        os.environ.update(req["env"])
        sys.stdin = io.StringIO(req["stdin"])
        kind = value = None
        while args and args[0].startswith("-") and args[0] != "-":
            opt = args.pop(0)
            if opt in ("-c", "-m"):
                if not args:
                    print(f"Argument expected for the {opt} option", file=sys.stderr)
                    return 2
                kind, value = opt, args.pop(0)
                break
            if opt in ("-V", "--version"):
                print("Python " + sys.version.split()[0])
                return 0
            if opt in ("-W", "-X"):
                if args:
                    args.pop(0)
                continue
            if opt in _IGNORED or opt.startswith(("-W", "-X")):
                continue
            print(f"unknown option {opt}", file=sys.stderr)
            return 2
        if kind is None:
            if args and args[0] != "-":
                kind, value = "file", args.pop(0)
            else:
                kind, value = "-c", sys.stdin.read()
                args = args[1:]
        if kind == "-c":
            sys.argv = ["-c", *args]
            sys.path.insert(0, "")
            main = {"__name__": "__main__", "__builtins__": builtins}
            exec(compile(value, "<string>", "exec"), main)
        elif kind == "-m":
            sys.argv = [value, *args]
            sys.path.insert(0, os.getcwd())
            runpy.run_module(value, run_name="__main__", alter_sys=True)
        else:
            path = os.path.abspath(value)
            if not os.path.exists(path):
                print(f"python: can't open file {path!r}: [Errno 2] No such file or directory", file=sys.stderr)
                return 2
            sys.argv = [value, *args]
            sys.path.insert(0, os.path.dirname(path))
            runpy.run_path(path, run_name="__main__")
        return 0
    except SystemExit as e:
        return _exit_code(e)
    except BaseException as e:
        _print_traceback(e)
        return 1
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        argv, stdin, environ, cwd, path, modules = saved
        sys.argv, sys.stdin, sys.path[:] = argv, stdin, path
        os.environ.clear()
        os.environ.update(environ)
        try:
            os.chdir(cwd)
        except OSError:
            pass
        for name in set(sys.modules) - modules:
            file = getattr(sys.modules[name], "__file__", None) or ""
            if file.startswith(tuple(USER_DIRS)):
                del sys.modules[name]
`;

// Pyodide's own files (its packages, unpacked) live in Emscripten's in-memory filesystem, MEMFS.
// Past 1 MB, MEMFS makes a growing file only 12.5% larger at a time and copies it at every step: a
// 43 MB library (DuckDB) written in chunks left over 300 MB of old copies behind. Double instead.
// Same contract as Emscripten's: `contents` holds at least `capacity` bytes and keeps its data.
function growFilesByDoubling({ filesystems: { MEMFS } }) {
  MEMFS.expandFileStorage = (node, capacity) => {
    const before = node.contents.length;
    if (before >= capacity) return;
    const data = MEMFS.getFileDataAsTypedArray(node);
    node.contents = new Uint8Array(Math.max(capacity, before * 2, 256));
    node.contents.set(data);
  };
}

// Start Pyodide with the VFS mounted: `writable` directories read-write, `sitePackages` read-only
// and on `sys.path`, the working directory `cwd`.
export async function startPython({ sitePackages, writable, cwd, env = {} }) {
  if (python) return;
  const pyodide = await bootPyodide();
  growFilesByDoubling(pyodide.FS);
  for (const dir of writable) mountVfs(pyodide, dir);
  mountVfs(pyodide, sitePackages, sitePackages, { readOnly: true });
  const module = pyodide.runPython("import types; types.ModuleType('_trapezium')");
  pyodide.runPython(RUNNER, { globals: module.__dict__ });
  module.USER_DIRS = pyodide.toPy(writable.map((dir) => `${dir.replace(/\/$/, "")}/`));
  module.XMLHttpRequest = HostXMLHttpRequest;
  module.host_spawn = hostSpawn;
  const sys = pyodide.pyimport("sys");
  sys.modules.set("_trapezium", module);
  pyodide.runPython(
    `import os, site; site.addsitedir(${JSON.stringify(sitePackages)}); os.chdir(${JSON.stringify(cwd)})`,
  );
  // The sandbox's guest environment replaces Pyodide's defaults (HOME=/home/pyodide...), as for
  // the shell's `python` command.
  const environ = pyodide.runPython("import os; os.environ");
  environ.clear();
  for (const [key, value] of Object.entries(env)) environ.set(key, String(value));
  environ.destroy();
  python = { pyodide, run: module.run, runCommand: module.run_command };
}

// Run Python `code`; resolves to its exit code. `invalidateCaches` after packages were installed.
export async function runPython(code, { invalidateCaches = false } = {}) {
  if (!python) throw new Error("Python has not been started");
  if (invalidateCaches) python.pyodide.runPython("import importlib; importlib.invalidate_caches()");
  return await python.run(code);
}

// Run `python ...` for the shell: `request` is `{ argv, stdin, cwd, env }`. Returns its exit code.
export function runPythonCommand(request, { invalidateCaches = false } = {}) {
  if (!python) throw new Error("Python has not been started");
  if (invalidateCaches) python.pyodide.runPython("import importlib; importlib.invalidate_caches()");
  return python.runCommand(JSON.stringify(request));
}

// Load Pyodide packages by lock name (with `loadPackage`, which also sets up their shared
// libraries). The host put their verified files in the assets; Pyodide reads them from there and
// can't fetch anything else. Rejects with Pyodide's messages if any package failed.
export async function loadPackages(names) {
  if (!python) throw new Error("Python has not been started");
  const errors = [];
  await hidingWebGlobals(() =>
    python.pyodide.loadPackage(names, {
      messageCallback: () => {},
      errorCallback: (message) => errors.push(message),
    }),
  );
  if (errors.length > 0) throw new Error(errors.join("\n"));
  python.pyodide.runPython("import importlib; importlib.invalidate_caches()");
}
