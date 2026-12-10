// trapezium Node API layer: `require`, `process`, `Buffer` and the core of `fs`, `path`, `url` and
// `util`, all over the host's VFS calls. Nothing here reaches the host OS.
// Loaded by bootstrap.js before it hides `Deno`.
import { bootPyodide, mountVfs } from "ext:trapezium/pyodide.js";

const core = globalThis.Deno.core;
const {
  op_trz_fs_stat,
  op_trz_fs_read,
  op_trz_fs_readdir,
  op_trz_resolve,
  op_trz_load,
  op_trz_write,
} = core.ops;

export const CWD = "/workspace";

// ---- errors ---------------------------------------------------------------------------------

const MESSAGES = {
  ENOENT: "no such file or directory",
  ENOTDIR: "not a directory",
  EISDIR: "illegal operation on a directory",
  EINVAL: "invalid argument",
  EROFS: "read-only file system",
};

// Ops fail with "[CODE] message"; turn that into a Node-style error with `code`.
function hostError(e, syscall, path) {
  const match = /^\[([A-Z_]+)\] ([\s\S]*)$/.exec(e?.message ?? "");
  if (!match) return e;
  const [, code, message] = match;
  const err =
    code in MESSAGES
      ? new Error(`${code}: ${MESSAGES[code]}, ${syscall} '${path}'`)
      : new Error(message);
  err.code = code;
  if (code in MESSAGES) {
    err.syscall = syscall;
    err.path = path;
  }
  return err;
}

function call(fn, syscall, path, ...args) {
  try {
    return fn(path, ...args);
  } catch (e) {
    throw hostError(e, syscall, path);
  }
}

// ---- path (POSIX) -----------------------------------------------------------------------------

function normalizeString(path, allowAboveRoot) {
  const out = [];
  for (const part of path.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
      else if (allowAboveRoot) out.push("..");
    } else {
      out.push(part);
    }
  }
  return out.join("/");
}

const path = {
  sep: "/",
  delimiter: ":",
  isAbsolute: (p) => String(p).startsWith("/"),
  normalize(p) {
    p = String(p);
    if (p === "") return ".";
    const abs = p.startsWith("/");
    const trailing = p.endsWith("/");
    let out = normalizeString(p, !abs);
    if (out === "" && !abs) out = ".";
    if (out !== "" && trailing) out += "/";
    return abs ? `/${out}` : out;
  },
  join(...parts) {
    const joined = parts
      .map(String)
      .filter((p) => p !== "")
      .join("/");
    return joined === "" ? "." : path.normalize(joined);
  },
  resolve(...parts) {
    let resolved = "";
    for (let i = parts.length - 1; i >= -1 && !resolved.startsWith("/"); i--) {
      const p = i >= 0 ? String(parts[i]) : CWD;
      if (p !== "") resolved = resolved === "" ? p : `${p}/${resolved}`;
    }
    const out = normalizeString(resolved, false);
    return `/${out}`;
  },
  relative(from, to) {
    const f = path.resolve(from).split("/").filter(Boolean);
    const t = path.resolve(to).split("/").filter(Boolean);
    let i = 0;
    while (i < f.length && i < t.length && f[i] === t[i]) i++;
    return [...Array(f.length - i).fill(".."), ...t.slice(i)].join("/");
  },
  dirname(p) {
    p = String(p);
    if (p === "") return ".";
    const trimmed = p.length > 1 ? p.replace(/\/+$/, "") : p;
    const i = trimmed.lastIndexOf("/");
    if (i === -1) return ".";
    if (i === 0) return "/";
    return trimmed.slice(0, i);
  },
  basename(p, ext) {
    p = String(p);
    const trimmed = p.length > 1 ? p.replace(/\/+$/, "") : p;
    let base = trimmed.slice(trimmed.lastIndexOf("/") + 1);
    if (ext !== undefined && base.endsWith(ext) && base !== ext) base = base.slice(0, -ext.length);
    return base;
  },
  extname(p) {
    const base = path.basename(p);
    const i = base.lastIndexOf(".");
    return i <= 0 ? "" : base.slice(i);
  },
  parse(p) {
    p = String(p);
    const root = p.startsWith("/") ? "/" : "";
    const base = path.basename(p);
    const ext = path.extname(p);
    let dir = path.dirname(p);
    if (dir === "." && !p.includes("/")) dir = "";
    return { root, dir, base, ext, name: ext ? base.slice(0, -ext.length) : base };
  },
  format(o) {
    const dir = o.dir || o.root || "";
    const base = o.base || `${o.name || ""}${o.ext || ""}`;
    if (!dir) return base;
    return dir === o.root ? `${dir}${base}` : `${dir}/${base}`;
  },
};
path.posix = path;

// ---- Buffer -----------------------------------------------------------------------------------

const HEX = Array.from({ length: 256 }, (_, i) => i.toString(16).padStart(2, "0"));

function latin1(bytes) {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  }
  return s;
}

function normalizeEncoding(enc = "utf8") {
  const e = String(enc).toLowerCase();
  if (e === "utf-8") return "utf8";
  if (e === "binary") return "latin1";
  if (e === "ucs2" || e === "ucs-2" || e === "utf-16le") return "utf16le";
  return e;
}

function encode(string, enc) {
  switch (normalizeEncoding(enc)) {
    case "utf8":
      return core.encode(string);
    case "hex": {
      const out = new Uint8Array(string.length >>> 1);
      for (let i = 0; i < out.length; i++) {
        const byte = Number.parseInt(string.slice(i * 2, i * 2 + 2), 16);
        if (Number.isNaN(byte)) return out.subarray(0, i);
        out[i] = byte;
      }
      return out;
    }
    case "base64":
    case "base64url": {
      const b64 = string
        .replace(/-/g, "+")
        .replace(/_/g, "/")
        .replace(/[^A-Za-z0-9+/]/g, "");
      const bin = atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4));
      return Uint8Array.from(bin, (c) => c.charCodeAt(0));
    }
    case "latin1":
    case "ascii":
      return Uint8Array.from(string, (c) => c.charCodeAt(0) & 0xff);
    case "utf16le": {
      const out = new Uint8Array(string.length * 2);
      for (let i = 0; i < string.length; i++) {
        const c = string.charCodeAt(i);
        out[i * 2] = c & 0xff;
        out[i * 2 + 1] = c >> 8;
      }
      return out;
    }
    default:
      throw new TypeError(`Unknown encoding: ${enc}`);
  }
}

function decode(bytes, enc) {
  switch (normalizeEncoding(enc)) {
    case "utf8":
      return new TextDecoder().decode(bytes);
    case "hex": {
      let s = "";
      for (const b of bytes) s += HEX[b];
      return s;
    }
    case "base64":
      return btoa(latin1(bytes));
    case "base64url":
      return btoa(latin1(bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
    case "latin1":
      return latin1(bytes);
    case "ascii":
      return latin1(bytes.map((b) => b & 0x7f));
    case "utf16le":
      return new TextDecoder("utf-16le").decode(bytes);
    default:
      throw new TypeError(`Unknown encoding: ${enc}`);
  }
}

class Buffer extends Uint8Array {
  static from(value, encodingOrOffset, length) {
    if (typeof value === "string") return Buffer.#wrap(encode(value, encodingOrOffset));
    if (value instanceof ArrayBuffer) {
      return new Buffer(
        value,
        encodingOrOffset ?? 0,
        length ?? value.byteLength - (encodingOrOffset ?? 0),
      );
    }
    if (ArrayBuffer.isView(value) || Array.isArray(value)) {
      const out = new Buffer(value.length);
      out.set(value);
      return out;
    }
    if (
      value &&
      typeof value === "object" &&
      value.type === "Buffer" &&
      Array.isArray(value.data)
    ) {
      return Buffer.from(value.data);
    }
    throw new TypeError(
      "The first argument must be a string, Buffer, ArrayBuffer, Array or array-like",
    );
  }
  static #wrap(bytes) {
    return new Buffer(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }
  static alloc(size, fill, encoding) {
    const out = new Buffer(size);
    if (fill !== undefined) out.fill(fill, 0, size, encoding);
    return out;
  }
  static allocUnsafe(size) {
    return new Buffer(size);
  }
  static isBuffer(value) {
    return value instanceof Buffer;
  }
  static isEncoding(enc) {
    return ["utf8", "hex", "base64", "base64url", "latin1", "ascii", "utf16le"].includes(
      normalizeEncoding(enc),
    );
  }
  static byteLength(value, encoding) {
    if (typeof value !== "string") return value.byteLength;
    return encode(value, encoding).length;
  }
  static concat(list, totalLength) {
    const total = totalLength ?? list.reduce((n, b) => n + b.length, 0);
    const out = Buffer.alloc(total);
    let offset = 0;
    for (const b of list) {
      if (offset >= total) break;
      out.set(b.subarray(0, total - offset), offset);
      offset += b.length;
    }
    return out;
  }
  static compare(a, b) {
    return a.compare(b);
  }
  fill(value, offset = 0, end = this.length, encoding) {
    if (typeof value === "string") {
      const bytes = encode(value, typeof offset === "string" ? offset : encoding);
      if (typeof offset === "string") offset = 0;
      if (bytes.length === 0) return super.fill(0, offset, end);
      for (let i = offset; i < end; i++) this[i] = bytes[(i - offset) % bytes.length];
      return this;
    }
    return super.fill(value, offset, end);
  }
  toString(encoding = "utf8", start = 0, end = this.length) {
    return decode(this.subarray(start, end), encoding);
  }
  toJSON() {
    return { type: "Buffer", data: Array.from(this) };
  }
  equals(other) {
    return this.compare(other) === 0;
  }
  compare(other) {
    const n = Math.min(this.length, other.length);
    for (let i = 0; i < n; i++) {
      if (this[i] !== other[i]) return this[i] < other[i] ? -1 : 1;
    }
    return Math.sign(this.length - other.length);
  }
  write(string, offset = 0, length, encoding = "utf8") {
    const bytes = encode(string, encoding).subarray(0, length ?? this.length - offset);
    this.set(bytes.subarray(0, this.length - offset), offset);
    return Math.min(bytes.length, this.length - offset);
  }
  subarray(start, end) {
    const view = super.subarray(start, end);
    return new Buffer(view.buffer, view.byteOffset, view.byteLength);
  }
  slice(start, end) {
    return this.subarray(start, end);
  }
}

// ---- process ------------------------------------------------------------------------------------

function writeStream(fd, s) {
  op_trz_write(fd, typeof s === "string" ? s : new TextDecoder().decode(s));
  return true;
}

const listeners = new Map();
const process = {
  argv: ["/usr/local/bin/node"],
  argv0: "node",
  env: {},
  execArgv: [],
  exitCode: undefined,
  pid: 1,
  ppid: 0,
  platform: "linux",
  arch: "x64",
  version: "v22.0.0",
  versions: { node: "22.0.0" },
  release: { name: "node" },
  cwd: () => CWD,
  chdir() {
    throw new Error("process.chdir() is not supported in the sandbox");
  },
  nextTick: (fn, ...args) => queueMicrotask(() => fn(...args)),
  hrtime: Object.assign(
    (prev) => {
      const ns = BigInt(Math.round(performance.now() * 1e6));
      const now = [Number(ns / 1_000_000_000n), Number(ns % 1_000_000_000n)];
      if (!prev) return now;
      let s = now[0] - prev[0];
      let n = now[1] - prev[1];
      if (n < 0) {
        s -= 1;
        n += 1e9;
      }
      return [s, n];
    },
    { bigint: () => BigInt(Math.round(performance.now() * 1e6)) },
  ),
  uptime: () => performance.now() / 1000,
  memoryUsage: () => ({ rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0 }),
  emitWarning: (warning) => console.warn(`Warning: ${warning?.message ?? warning}`),
  exit(code = 0) {
    throw new Error(`process.exit(${code}) called`);
  },
  stdout: { write: (s) => writeStream(1, s), isTTY: false, fd: 1 },
  stderr: { write: (s) => writeStream(2, s), isTTY: false, fd: 2 },
  on(event, fn) {
    listeners.set(event, [...(listeners.get(event) ?? []), fn]);
    return process;
  },
  off(event, fn) {
    listeners.set(
      event,
      (listeners.get(event) ?? []).filter((f) => f !== fn),
    );
    return process;
  },
  emit(event, ...args) {
    for (const fn of listeners.get(event) ?? []) fn(...args);
    return (listeners.get(event) ?? []).length > 0;
  },
};
process.once = process.on;
process.addListener = process.on;
process.removeListener = process.off;

// ---- fs -----------------------------------------------------------------------------------------

function toPath(p) {
  if (typeof URL === "function" && p instanceof URL) return fileURLToPath(p);
  if (typeof p !== "string") p = String(p);
  return path.resolve(p);
}

class Stats {
  constructor(isDir, size) {
    this.dev = 1;
    this.ino = 0;
    this.mode = isDir ? 0o40555 : 0o100444;
    this.nlink = 1;
    this.uid = 0;
    this.gid = 0;
    this.rdev = 0;
    this.size = size;
    this.blksize = 4096;
    this.blocks = Math.ceil(size / 512);
    this.atimeMs = this.mtimeMs = this.ctimeMs = this.birthtimeMs = 0;
    this.atime = this.mtime = this.ctime = this.birthtime = new Date(0);
  }
  isFile() {
    return (this.mode & 0o170000) === 0o100000;
  }
  isDirectory() {
    return (this.mode & 0o170000) === 0o40000;
  }
  isSymbolicLink() {
    return false;
  }
  isFIFO() {
    return false;
  }
  isSocket() {
    return false;
  }
  isBlockDevice() {
    return false;
  }
  isCharacterDevice() {
    return false;
  }
}

class Dirent {
  constructor(name, isDir, parentPath) {
    this.name = name;
    this.parentPath = parentPath;
    this.path = parentPath;
    this.#dir = isDir;
  }
  #dir;
  isFile() {
    return !this.#dir;
  }
  isDirectory() {
    return this.#dir;
  }
  isSymbolicLink() {
    return false;
  }
}

function readOnly(syscall, p) {
  const err = new Error(`EROFS: ${MESSAGES.EROFS}, ${syscall} '${p}'`);
  err.code = "EROFS";
  err.syscall = syscall;
  err.path = p;
  return err;
}

const fs = {
  existsSync(p) {
    try {
      return op_trz_fs_stat(toPath(p)) !== null;
    } catch {
      return false;
    }
  },
  statSync(p, options = {}) {
    const target = toPath(p);
    const stat = call(op_trz_fs_stat, "stat", target);
    if (stat === null) {
      if (options.throwIfNoEntry === false) return undefined;
      throw hostError(new Error("[ENOENT] "), "stat", target);
    }
    return new Stats(stat.is_dir, stat.size);
  },
  readFileSync(p, options) {
    const target = toPath(p);
    const encoding = typeof options === "string" ? options : options?.encoding;
    const bytes = call(op_trz_fs_read, "open", target);
    const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    return encoding ? buf.toString(encoding) : buf;
  },
  readdirSync(p, options = {}) {
    const target = toPath(p);
    const entries = call(op_trz_fs_readdir, "scandir", target);
    return options.withFileTypes
      ? entries.map(([name, isDir]) => new Dirent(name, isDir, target))
      : entries.map(([name]) => name);
  },
  realpathSync(p) {
    fs.statSync(p);
    return toPath(p);
  },
  accessSync(p) {
    fs.statSync(p);
  },
  // Guest writes to the VFS come with the writable VFS ops (phase 2).
  writeFileSync(p) {
    throw readOnly("open", toPath(p));
  },
  mkdirSync(p) {
    throw readOnly("mkdir", toPath(p));
  },
};
fs.lstatSync = fs.statSync;
fs.realpathSync.native = fs.realpathSync;
const promisified =
  (fn) =>
  async (...args) =>
    fn(...args);
fs.promises = {
  readFile: promisified(fs.readFileSync),
  readdir: promisified(fs.readdirSync),
  stat: promisified(fs.statSync),
  lstat: promisified(fs.statSync),
  realpath: promisified(fs.realpathSync),
  access: promisified(fs.accessSync),
  writeFile: promisified(fs.writeFileSync),
  mkdir: promisified(fs.mkdirSync),
};
// Callback forms: `fs.readFile(path, [options], cb)`.
for (const [name, sync] of [
  ["readFile", fs.readFileSync],
  ["readdir", fs.readdirSync],
  ["stat", fs.statSync],
  ["lstat", fs.statSync],
  ["realpath", fs.realpathSync],
  ["access", fs.accessSync],
]) {
  fs[name] = (...args) => {
    const cb = args.pop();
    queueMicrotask(() => {
      let result;
      try {
        result = sync(...args);
      } catch (e) {
        cb(e);
        return;
      }
      cb(null, result);
    });
  };
}
fs.exists = (p, cb) => queueMicrotask(() => cb(fs.existsSync(p)));

// ---- url / util ----------------------------------------------------------------------------------

function fileURLToPath(url) {
  const s = String(url);
  if (!s.startsWith("file://")) throw new TypeError("The URL must be of scheme file");
  return decodeURIComponent(s.slice("file://".length).replace(/^[^/]*/, ""));
}

function pathToFileURL(p) {
  const href = `file://${encodeURI(path.resolve(p)).replace(/[?#]/g, encodeURIComponent)}`;
  return typeof URL === "function" ? new URL(href) : { href, toString: () => href };
}

function inspect(value) {
  if (typeof value === "string") return `'${value}'`;
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
}

const util = {
  inspect,
  format: (fmt, ...args) =>
    typeof fmt === "string"
      ? fmt.replace(/%[sdifjoO%]/g, (m) => {
          if (m === "%%") return "%";
          if (args.length === 0) return m;
          const a = args.shift();
          if (m === "%d" || m === "%i") return String(Number.parseInt(a, 10));
          if (m === "%f") return String(Number.parseFloat(a));
          if (m === "%s") return String(a);
          return inspect(a);
        }) + args.map((a) => ` ${typeof a === "string" ? a : inspect(a)}`).join("")
      : [fmt, ...args].map(inspect).join(" "),
  inherits(ctor, superCtor) {
    Object.setPrototypeOf(ctor.prototype, superCtor.prototype);
    Object.setPrototypeOf(ctor, superCtor);
    ctor.super_ = superCtor;
  },
  promisify:
    (fn) =>
    (...args) =>
      new Promise((resolve, reject) =>
        fn(...args, (err, value) => (err ? reject(err) : resolve(value))),
      ),
  deprecate: (fn) => fn,
  types: {
    isPromise: (v) => v instanceof Promise,
    isDate: (v) => v instanceof Date,
    isRegExp: (v) => v instanceof RegExp,
    isUint8Array: (v) => v instanceof Uint8Array,
  },
  TextDecoder: globalThis.TextDecoder,
  TextEncoder: globalThis.TextEncoder,
};

// ---- modules --------------------------------------------------------------------------------------

const BUILTINS = {
  buffer: { Buffer },
  fs,
  path,
  process,
  url: { fileURLToPath, pathToFileURL },
  util,
};

function builtin(name) {
  const mod = BUILTINS[name];
  if (!mod) throw new Error(`Cannot find module 'node:${name}'`);
  return mod;
}

const cache = Object.create(null);

function makeRequire(fromPath) {
  const resolve = (specifier) => {
    try {
      return op_trz_resolve(String(specifier), fromPath, "require");
    } catch (e) {
      const err = hostError(e);
      if (err.code === "ERR_MODULE_NOT_FOUND") err.code = "MODULE_NOT_FOUND";
      throw err;
    }
  };
  const require = (specifier) => {
    const resolved = resolve(specifier);
    if (resolved.startsWith("node:")) return builtin(resolved.slice(5));
    return requireCjs(resolved);
  };
  require.resolve = (specifier) => {
    const resolved = resolve(specifier);
    return resolved.startsWith("node:") ? resolved.slice(5) : resolved;
  };
  require.cache = cache;
  require.main = undefined;
  return require;
}

const CJS_PARAMS = ["exports", "require", "module", "__filename", "__dirname"];

// Load (once) and run a module as CommonJS. ES modules can't be `require`d synchronously here.
function requireCjs(file) {
  const cached = cache[file];
  if (cached) return cached.exports;
  let loaded;
  try {
    loaded = op_trz_load(file);
  } catch (e) {
    throw hostError(e, "open", file);
  }
  const module = {
    id: file,
    filename: file,
    path: path.dirname(file),
    exports: {},
    loaded: false,
    children: [],
    paths: [],
  };
  if (loaded.format === "esm") {
    const err = new Error(`require() of ES module ${file} is not supported; use import`);
    err.code = "ERR_REQUIRE_ESM";
    throw err;
  }
  cache[file] = module;
  try {
    if (loaded.format === "json") {
      module.exports = JSON.parse(loaded.source);
    } else {
      const [fn, error] = core.compileFunction(
        loaded.source,
        `file://${file}`,
        undefined,
        CJS_PARAMS,
      );
      if (error) throw error.thrown;
      module.require = makeRequire(file);
      fn.call(module.exports, module.exports, module.require, module, file, path.dirname(file));
    }
  } catch (e) {
    delete cache[file];
    throw e;
  }
  module.loaded = true;
  return module.exports;
}

export function install() {
  Object.defineProperty(globalThis, Symbol.for("trapezium.internal"), {
    value: Object.freeze({ builtin, requireCjs, bootPyodide, mountVfs }),
  });
  Object.assign(globalThis, {
    global: globalThis,
    process,
    Buffer,
  });
}
