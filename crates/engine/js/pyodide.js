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

# Guests can't start processes. Pyodide fails some ways of trying deep inside (multiprocessing's
# semaphores) and lets others pretend to work (os.system returns 0): every way raises the
# documented error instead, named in the message so it shows on stderr.
def _spawn_denied(*_args, **_kwargs):
    import errno
    raise PermissionError(errno.EPERM, "starting a process isn't possible in the sandbox (process_spawn_denied)")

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

def _deny_processes():
    import os, subprocess
    for name in (
        "system", "popen", "fork", "forkpty", "posix_spawn", "posix_spawnp",
        "execv", "execve", "execvp", "execvpe", "execl", "execle", "execlp", "execlpe",
        "spawnv", "spawnve", "spawnvp", "spawnvpe", "spawnl", "spawnle", "spawnlp", "spawnlpe",
    ):
        if hasattr(os, name):
            setattr(os, name, _spawn_denied)

    class Popen(subprocess.Popen):
        def __init__(self, *args, **kwargs):
            self._child_created = False
            _spawn_denied()

    subprocess.Popen = Popen
    sys.meta_path.insert(0, _PatchOnImport())

_deny_processes()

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

// Start Pyodide with the VFS mounted: `writable` directories read-write, `sitePackages` read-only
// and on `sys.path`, the working directory `cwd`.
export async function startPython({ sitePackages, writable, cwd }) {
  if (python) return;
  const pyodide = await bootPyodide();
  for (const dir of writable) mountVfs(pyodide, dir);
  mountVfs(pyodide, sitePackages, sitePackages, { readOnly: true });
  const module = pyodide.runPython("import types; types.ModuleType('_trapezium')");
  pyodide.runPython(RUNNER, { globals: module.__dict__ });
  module.USER_DIRS = pyodide.toPy(writable.map((dir) => `${dir.replace(/\/$/, "")}/`));
  module.XMLHttpRequest = HostXMLHttpRequest;
  const sys = pyodide.pyimport("sys");
  sys.modules.set("_trapezium", module);
  pyodide.runPython(
    `import os, site; site.addsitedir(${JSON.stringify(sitePackages)}); os.chdir(${JSON.stringify(cwd)})`,
  );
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
