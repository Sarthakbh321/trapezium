// trapezium Node API layer: `require`, `process`, `Buffer` and the core of `fs`, `path`, `url` and
// `util`, all over the host's VFS calls. Nothing here reaches the host OS.
// Loaded by bootstrap.js before it hides `Deno`.
import {
  bootPyodide,
  loadPackages,
  mountVfs,
  runPython,
  runPythonCommand,
  startPython,
} from "ext:trapezium/pyodide.js";

const core = globalThis.Deno.core;
const {
  op_trz_fs_mkdir,
  op_trz_fs_read,
  op_trz_fs_readdir,
  op_trz_fs_remove_all,
  op_trz_fs_rename,
  op_trz_fs_rmdir,
  op_trz_fs_stat,
  op_trz_fs_truncate,
  op_trz_fs_unlink,
  op_trz_fs_utimes,
  op_trz_fs_write,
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
  EEXIST: "file already exists",
  ENOTEMPTY: "directory not empty",
  ENAMETOOLONG: "name too long",
  ENOSPC: "no space left on device",
  EBADF: "bad file descriptor",
  EPERM: "operation not permitted",
};

// Linux errno values, as Node reports them (negated).
const ERRNO = {
  EPERM: 1,
  ENOENT: 2,
  EBADF: 9,
  EEXIST: 17,
  ENOTDIR: 20,
  EISDIR: 21,
  EINVAL: 22,
  ENOSPC: 28,
  ENAMETOOLONG: 36,
  ENOTEMPTY: 39,
};

// Ops fail with "[CODE] message"; turn that into a Node-style error with `code`.
function hostError(e, syscall, path) {
  const match = /^\[([A-Z_]+)\] ([\s\S]*)$/.exec(e?.message ?? "");
  if (!match) return e;
  const [, code, message] = match;
  if (!(code in MESSAGES)) {
    const err = new Error(message);
    err.code = code;
    return err;
  }
  const where = path === undefined ? syscall : `${syscall} '${path}'`;
  const err = new Error(`${code}: ${MESSAGES[code]}, ${where}`);
  err.code = code;
  err.errno = -ERRNO[code];
  err.syscall = syscall;
  if (path !== undefined) err.path = path;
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
// Every call goes to the host's VFS. Writes are checked there against the sandbox's limits (a full
// filesystem is `ENOSPC`). File descriptors are buffered here and written back on close or fsync.

function toPath(p) {
  if (typeof URL === "function" && p instanceof URL) return fileURLToPath(p);
  if (typeof p !== "string") p = String(p);
  return path.resolve(p);
}

function fsError(code, syscall, p) {
  return hostError(new Error(`[${code}] `), syscall, p);
}

function toBytes(data, encoding) {
  if (typeof data === "string") return encode(data, encoding ?? "utf8");
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  const err = new TypeError(
    'The "data" argument must be of type string or an instance of Buffer, TypedArray, or DataView.',
  );
  err.code = "ERR_INVALID_ARG_TYPE";
  throw err;
}

const constants = {
  F_OK: 0,
  R_OK: 4,
  W_OK: 2,
  X_OK: 1,
  O_RDONLY: 0,
  O_WRONLY: 1,
  O_RDWR: 2,
  O_CREAT: 0o100,
  O_EXCL: 0o200,
  O_TRUNC: 0o1000,
  O_APPEND: 0o2000,
  COPYFILE_EXCL: 1,
  COPYFILE_FICLONE: 2,
  COPYFILE_FICLONE_FORCE: 4,
  S_IFMT: 0o170000,
  S_IFREG: 0o100000,
  S_IFDIR: 0o40000,
};

const FLAGS = {
  r: "r",
  rs: "r",
  sr: "r",
  "r+": "r+",
  "rs+": "r+",
  "sr+": "r+",
  w: "w",
  wx: "wx",
  xw: "wx",
  "w+": "w+",
  "wx+": "wx+",
  "xw+": "wx+",
  a: "a",
  as: "a",
  sa: "a",
  ax: "ax",
  xa: "ax",
  "a+": "a+",
  "as+": "a+",
  "sa+": "a+",
  "ax+": "ax+",
  "xa+": "ax+",
};

// Parse `open` flags (a string like "a+" or a number of O_* bits).
function parseFlags(flags = "r") {
  if (typeof flags === "number") {
    const access = flags & 3;
    return {
      read: access !== constants.O_WRONLY,
      write: access !== constants.O_RDONLY,
      create: (flags & constants.O_CREAT) !== 0,
      exclusive: (flags & constants.O_EXCL) !== 0,
      truncate: (flags & constants.O_TRUNC) !== 0,
      append: (flags & constants.O_APPEND) !== 0,
    };
  }
  const f = FLAGS[flags];
  if (f === undefined) {
    const err = new TypeError(`The value "${flags}" is invalid for option "flags"`);
    err.code = "ERR_INVALID_ARG_VALUE";
    throw err;
  }
  return {
    read: f.startsWith("r") || f.endsWith("+"),
    write: !f.startsWith("r") || f.endsWith("+"),
    create: !f.startsWith("r"),
    exclusive: f.includes("x"),
    truncate: f.startsWith("w"),
    append: f.startsWith("a"),
  };
}

const writeMode = (f) => (f.exclusive ? "create_new" : f.append ? "append" : "truncate");

class Stats {
  constructor(isDir, size, mtimeMs = 0) {
    this.dev = 1;
    this.ino = 0;
    this.mode = isDir ? 0o40755 : 0o100644;
    this.nlink = 1;
    this.uid = 0;
    this.gid = 0;
    this.rdev = 0;
    this.size = size;
    this.blksize = 4096;
    this.blocks = Math.ceil(size / 512);
    this.atimeMs = this.mtimeMs = this.ctimeMs = this.birthtimeMs = mtimeMs;
    this.atime = this.mtime = this.ctime = this.birthtime = new Date(mtimeMs);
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

// ---- file descriptors

const fds = new Map();
let nextFd = 3;

function fileOf(fd, syscall) {
  const file = fds.get(fd);
  if (!file) throw fsError("EBADF", syscall);
  return file;
}

// The file's bytes, loaded from the VFS on first use. `data` may be longer than `size`.
function contents(file) {
  if (file.data === null) {
    const bytes = call(op_trz_fs_read, "read", file.path);
    file.data = new Uint8Array(bytes);
    file.size = bytes.length;
  }
  return file.data;
}

function reserve(file, end) {
  const data = contents(file);
  if (end > data.length) {
    const grown = new Uint8Array(Math.max(end, data.length * 2, 64));
    grown.set(data.subarray(0, file.size));
    file.data = grown;
  }
  if (end > file.size) {
    file.data.fill(0, file.size, end);
    file.size = end;
  }
}

function flush(file) {
  if (!file.dirty) return;
  call((p) => op_trz_fs_write(p, file.data.subarray(0, file.size), "truncate"), "write", file.path);
  file.dirty = false;
}

function openSync(p, flags = "r") {
  const target = toPath(p);
  const f = parseFlags(flags);
  const stat = call(op_trz_fs_stat, "open", target);
  if (stat?.is_dir && f.write) throw fsError("EISDIR", "open", target);
  if (stat === null) {
    if (!f.create) throw fsError("ENOENT", "open", target);
    call((q) => op_trz_fs_write(q, new Uint8Array(0), "create_new"), "open", target);
  } else if (f.create && f.exclusive) {
    throw fsError("EEXIST", "open", target);
  } else if (f.truncate && !stat.is_dir) {
    call((q) => op_trz_fs_write(q, new Uint8Array(0), "truncate"), "open", target);
  }
  const fd = nextFd++;
  fds.set(fd, {
    path: target,
    flags: f,
    isDir: Boolean(stat?.is_dir),
    position: 0,
    data: null,
    size: 0,
    dirty: false,
  });
  return fd;
}

function closeSync(fd) {
  const file = fileOf(fd, "close");
  fds.delete(fd);
  flush(file);
}

// writeSync(fd, buffer[, offset[, length[, position]]]) or writeSync(fd, string[, position[, encoding]])
function writeSync(fd, data, a, b, c) {
  const file = fileOf(fd, "write");
  if (!file.flags.write) throw fsError("EBADF", "write");
  let bytes;
  let position;
  if (typeof data === "string") {
    bytes = toBytes(data, b);
    position = a;
  } else {
    const view = toBytes(data);
    const options = a !== null && typeof a === "object" ? a : { offset: a, length: b, position: c };
    const offset = options.offset ?? 0;
    bytes = view.subarray(offset, offset + (options.length ?? view.length - offset));
    position = options.position;
  }
  contents(file);
  const at = file.flags.append ? file.size : (position ?? file.position);
  reserve(file, at + bytes.length);
  file.data.set(bytes, at);
  file.dirty = true;
  if (position === undefined || position === null || file.flags.append) {
    file.position = at + bytes.length;
  }
  return bytes.length;
}

// readSync(fd, buffer[, offset[, length[, position]]]) or readSync(fd, buffer, options)
function readSync(fd, buffer, a, b, c) {
  const file = fileOf(fd, "read");
  if (!file.flags.read) throw fsError("EBADF", "read");
  if (file.isDir) throw fsError("EISDIR", "read");
  const options = a !== null && typeof a === "object" ? a : { offset: a, length: b, position: c };
  const target = toBytes(buffer);
  const offset = options.offset ?? 0;
  const length = options.length ?? target.length - offset;
  const at = options.position ?? file.position;
  const data = contents(file);
  const n = Math.max(0, Math.min(length, file.size - at));
  target.set(data.subarray(at, at + n), offset);
  if (options.position === undefined || options.position === null) file.position = at + n;
  return n;
}

function fstatSync(fd) {
  const file = fileOf(fd, "fstat");
  const stat = fs.statSync(file.path);
  return file.data === null ? stat : new Stats(false, file.size, stat.mtimeMs);
}

function ftruncateSync(fd, len = 0) {
  const file = fileOf(fd, "ftruncate");
  contents(file);
  reserve(file, len);
  file.size = len;
  file.dirty = true;
}

// ---- streams (a minimal subset: enough for write-then-end and read-then-pipe)

class Emitter {
  #listeners = new Map();
  on(event, fn) {
    this.#listeners.set(event, [...(this.#listeners.get(event) ?? []), fn]);
    return this;
  }
  once(event, fn) {
    const wrapped = (...args) => {
      this.off(event, wrapped);
      fn(...args);
    };
    return this.on(event, wrapped);
  }
  off(event, fn) {
    this.#listeners.set(
      event,
      (this.#listeners.get(event) ?? []).filter((f) => f !== fn),
    );
    return this;
  }
  emit(event, ...args) {
    const fns = this.#listeners.get(event) ?? [];
    for (const fn of fns) fn(...args);
    return fns.length > 0;
  }
}
Emitter.prototype.addListener = Emitter.prototype.on;
Emitter.prototype.removeListener = Emitter.prototype.off;

class WriteStream extends Emitter {
  constructor(p, options = {}) {
    super();
    if (typeof options === "string") options = { encoding: options };
    this.path = p;
    this.bytesWritten = 0;
    this.writable = true;
    this.fd = openSync(p, options.flags ?? "w");
    queueMicrotask(() => {
      this.emit("open", this.fd);
      this.emit("ready");
    });
  }
  write(chunk, encoding, cb) {
    if (typeof encoding === "function") [cb, encoding] = [encoding, undefined];
    try {
      this.bytesWritten += writeSync(this.fd, toBytes(chunk, encoding));
    } catch (e) {
      queueMicrotask(() => {
        cb?.(e);
        this.emit("error", e);
      });
      return false;
    }
    if (cb) queueMicrotask(() => cb(null));
    return true;
  }
  end(chunk, encoding, cb) {
    if (typeof chunk === "function") [cb, chunk] = [chunk, undefined];
    if (typeof encoding === "function") [cb, encoding] = [encoding, undefined];
    if (chunk !== undefined && chunk !== null) this.write(chunk, encoding);
    if (this.writable) {
      this.writable = false;
      try {
        closeSync(this.fd);
      } catch (e) {
        queueMicrotask(() => this.emit("error", e));
        return this;
      }
      queueMicrotask(() => {
        this.emit("finish");
        this.emit("close");
        cb?.();
      });
    }
    return this;
  }
  close(cb) {
    return this.end(cb);
  }
  destroy() {
    if (this.writable) this.end();
    return this;
  }
}

class ReadStream extends Emitter {
  constructor(p, options = {}) {
    super();
    if (typeof options === "string") options = { encoding: options };
    this.path = p;
    this.readable = true;
    let bytes;
    try {
      bytes = fs.readFileSync(p);
    } catch (e) {
      queueMicrotask(() => this.emit("error", e));
      return;
    }
    const start = options.start ?? 0;
    const end = options.end === undefined ? bytes.length : options.end + 1;
    const chunk = bytes.subarray(start, end);
    queueMicrotask(() => {
      this.emit("open");
      this.emit("ready");
      if (chunk.length > 0) {
        this.emit("data", options.encoding ? chunk.toString(options.encoding) : chunk);
      }
      this.readable = false;
      this.emit("end");
      this.emit("close");
    });
  }
  pipe(dest) {
    this.on("data", (chunk) => dest.write(chunk));
    this.on("end", () => dest.end());
    return dest;
  }
  setEncoding() {
    return this;
  }
}

// ---- the module

function copyFileSync(src, dest, mode = 0) {
  const bytes = fs.readFileSync(src);
  const target = toPath(dest);
  const how = mode & constants.COPYFILE_EXCL ? "create_new" : "truncate";
  call((p) => op_trz_fs_write(p, bytes, how), "copyfile", target);
}

function isDirError(p) {
  const err = new Error(`Path is a directory: rm returned EISDIR (is a directory) ${p}`);
  err.code = "ERR_FS_EISDIR";
  return err;
}

const fs = {
  constants,
  F_OK: constants.F_OK,
  R_OK: constants.R_OK,
  W_OK: constants.W_OK,
  X_OK: constants.X_OK,
  Stats,
  Dirent,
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
      throw fsError("ENOENT", "stat", target);
    }
    return new Stats(stat.is_dir, stat.size, stat.mtime);
  },
  readFileSync(p, options) {
    const encoding = typeof options === "string" ? options : options?.encoding;
    let buf;
    if (typeof p === "number") {
      const file = fileOf(p, "read");
      const data = contents(file);
      buf = Buffer.from(data.subarray(file.position, file.size));
      file.position = file.size;
    } else {
      const bytes = call(op_trz_fs_read, "open", toPath(p));
      buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    }
    return encoding ? buf.toString(encoding) : buf;
  },
  readdirSync(p, options = {}) {
    const target = toPath(p);
    if (typeof options === "string") options = { encoding: options };
    const out = [];
    const walk = (dir, prefix) => {
      for (const [name, isDir] of call(op_trz_fs_readdir, "scandir", dir)) {
        const rel = prefix ? `${prefix}/${name}` : name;
        out.push(options.withFileTypes ? new Dirent(name, isDir, dir) : rel);
        if (options.recursive && isDir) walk(`${dir}/${name}`, rel);
      }
    };
    walk(target, "");
    return out;
  },
  realpathSync(p) {
    fs.statSync(p);
    return toPath(p);
  },
  accessSync(p) {
    fs.statSync(p);
  },
  writeFileSync(p, data, options) {
    const opts = typeof options === "string" ? { encoding: options } : (options ?? {});
    const bytes = toBytes(data, opts.encoding);
    if (typeof p === "number") {
      writeSync(p, bytes);
      return;
    }
    const target = toPath(p);
    const mode = writeMode(parseFlags(opts.flag ?? "w"));
    call((q) => op_trz_fs_write(q, bytes, mode), "open", target);
  },
  appendFileSync(p, data, options) {
    const opts = typeof options === "string" ? { encoding: options } : (options ?? {});
    fs.writeFileSync(p, data, { ...opts, flag: opts.flag ?? "a" });
  },
  mkdirSync(p, options) {
    const target = toPath(p);
    const recursive = typeof options === "object" && options !== null && options.recursive;
    if (!recursive) {
      call((q) => op_trz_fs_mkdir(q, false), "mkdir", target);
      return undefined;
    }
    // Node returns the first directory it created (or undefined if none).
    let first;
    for (let dir = target; !fs.existsSync(dir); dir = path.dirname(dir)) first = dir;
    call((q) => op_trz_fs_mkdir(q, true), "mkdir", target);
    return first;
  },
  mkdtempSync(prefix) {
    const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    for (;;) {
      const random = crypto.getRandomValues(new Uint8Array(6));
      const candidate = `${prefix}${Array.from(random, (b) => chars[b % chars.length]).join("")}`;
      try {
        call((q) => op_trz_fs_mkdir(q, false), "mkdtemp", toPath(candidate));
        return candidate;
      } catch (e) {
        if (e.code !== "EEXIST") throw e;
      }
    }
  },
  rmSync(p, options = {}) {
    const target = toPath(p);
    const stat = call(op_trz_fs_stat, "rm", target);
    if (stat === null) {
      if (options.force) return;
      throw fsError("ENOENT", "rm", target);
    }
    if (stat.is_dir && !options.recursive) throw isDirError(target);
    call(op_trz_fs_remove_all, "rm", target);
  },
  rmdirSync(p, options = {}) {
    const target = toPath(p);
    call(options.recursive ? op_trz_fs_remove_all : op_trz_fs_rmdir, "rmdir", target);
  },
  unlinkSync(p) {
    call(op_trz_fs_unlink, "unlink", toPath(p));
  },
  renameSync(from, to) {
    const source = toPath(from);
    call((q) => op_trz_fs_rename(q, toPath(to)), "rename", source);
  },
  copyFileSync,
  cpSync(src, dest, options = {}) {
    const from = toPath(src);
    const to = toPath(dest);
    if (fs.statSync(from).isDirectory()) {
      if (!options.recursive) {
        const err = new Error(`Recursive option is required to copy a directory: ${from}`);
        err.code = "ERR_FS_EISDIR";
        throw err;
      }
      fs.mkdirSync(to, { recursive: true });
      for (const name of fs.readdirSync(from)) {
        fs.cpSync(`${from}/${name}`, `${to}/${name}`, options);
      }
      return;
    }
    if (fs.existsSync(to) && options.force === false) {
      if (options.errorOnExist) throw fsError("EEXIST", "cp", to);
      return;
    }
    copyFileSync(from, to);
  },
  truncateSync(p, len = 0) {
    if (typeof p === "number") {
      ftruncateSync(p, len);
      return;
    }
    call((q) => op_trz_fs_truncate(q, len), "open", toPath(p));
  },
  // No owners or modes in the VFS: these only check that the path exists.
  chmodSync(p) {
    fs.statSync(p);
  },
  chownSync(p) {
    fs.statSync(p);
  },
  // Only the modification time is stored. Times are seconds, Dates or numeric strings, as in Node.
  utimesSync(p, _atime, mtime) {
    const ms = mtime instanceof Date ? mtime.getTime() : Number(mtime) * 1000;
    if (!Number.isFinite(ms) || ms < 0) throw fsError("EINVAL", "utime", toPath(p));
    call((q) => op_trz_fs_utimes(q, Math.round(ms)), "utime", toPath(p));
  },
  symlinkSync(_target, p) {
    throw fsError("EPERM", "symlink", toPath(p));
  },
  linkSync(_existing, p) {
    throw fsError("EPERM", "link", toPath(p));
  },
  readlinkSync(p) {
    throw fsError("EINVAL", "readlink", toPath(p));
  },
  openSync,
  closeSync,
  readSync,
  writeSync,
  fstatSync,
  ftruncateSync,
  fsyncSync(fd) {
    flush(fileOf(fd, "fsync"));
  },
  fdatasyncSync(fd) {
    flush(fileOf(fd, "fdatasync"));
  },
  createWriteStream: (p, options) => new WriteStream(p, options),
  createReadStream: (p, options) => new ReadStream(p, options),
  WriteStream,
  ReadStream,
};
fs.lstatSync = fs.statSync;
fs.realpathSync.native = fs.realpathSync;
fs.lutimesSync = fs.utimesSync;
fs.lchownSync = fs.chownSync;
fs.fchmodSync = (fd) => void fileOf(fd, "fchmod");
fs.futimesSync = (fd) => void fileOf(fd, "futime");

// `fs.promises.open` returns a FileHandle over the same descriptors.
class FileHandle {
  constructor(fd) {
    this.fd = fd;
  }
  async readFile(options) {
    return fs.readFileSync(this.fd, options);
  }
  async writeFile(data, options) {
    const encoding = typeof options === "string" ? options : options?.encoding;
    writeSync(this.fd, toBytes(data, encoding));
  }
  async appendFile(data, options) {
    return this.writeFile(data, options);
  }
  async write(data, ...rest) {
    const bytesWritten = writeSync(this.fd, data, ...rest);
    return { bytesWritten, buffer: data };
  }
  async read(buffer, ...rest) {
    const bytesRead = readSync(this.fd, buffer, ...rest);
    return { bytesRead, buffer };
  }
  async stat() {
    return fstatSync(this.fd);
  }
  async truncate(len) {
    ftruncateSync(this.fd, len);
  }
  async sync() {
    fs.fsyncSync(this.fd);
  }
  async close() {
    closeSync(this.fd);
  }
}

const promisified =
  (fn) =>
  async (...args) =>
    fn(...args);
const ASYNC = [
  ["readFile", "readFileSync"],
  ["readdir", "readdirSync"],
  ["stat", "statSync"],
  ["lstat", "lstatSync"],
  ["realpath", "realpathSync"],
  ["access", "accessSync"],
  ["writeFile", "writeFileSync"],
  ["appendFile", "appendFileSync"],
  ["mkdir", "mkdirSync"],
  ["mkdtemp", "mkdtempSync"],
  ["rm", "rmSync"],
  ["rmdir", "rmdirSync"],
  ["unlink", "unlinkSync"],
  ["rename", "renameSync"],
  ["copyFile", "copyFileSync"],
  ["cp", "cpSync"],
  ["truncate", "truncateSync"],
  ["chmod", "chmodSync"],
  ["chown", "chownSync"],
  ["utimes", "utimesSync"],
  ["symlink", "symlinkSync"],
  ["link", "linkSync"],
  ["readlink", "readlinkSync"],
];
fs.promises = Object.fromEntries(ASYNC.map(([name, sync]) => [name, promisified(fs[sync])]));
fs.promises.open = async (p, flags) => new FileHandle(openSync(p, flags));
fs.promises.constants = constants;

// Callback forms: `fs.readFile(path, [options], cb)`.
const callbackify =
  (sync, results = (r) => [r]) =>
  (...args) => {
    const cb = args.pop();
    if (typeof cb !== "function") {
      const err = new TypeError('The "cb" argument must be of type function');
      err.code = "ERR_INVALID_ARG_TYPE";
      throw err;
    }
    queueMicrotask(() => {
      let result;
      try {
        result = sync(...args);
      } catch (e) {
        cb(e);
        return;
      }
      cb(null, ...results(result, args));
    });
  };
for (const [name, sync] of ASYNC) fs[name] = callbackify(fs[sync]);
fs.open = callbackify(openSync);
fs.close = callbackify(closeSync);
fs.fstat = callbackify(fstatSync);
fs.ftruncate = callbackify(ftruncateSync);
fs.fsync = callbackify(fs.fsyncSync);
fs.write = callbackify(writeSync, (n, args) => [n, args[1]]);
fs.read = callbackify(readSync, (n, args) => [n, args[1]]);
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
    value: Object.freeze({
      builtin,
      requireCjs,
      bootPyodide,
      mountVfs,
      startPython,
      runPython,
      runPythonCommand,
      loadPackages,
    }),
  });
  Object.assign(globalThis, {
    global: globalThis,
    process,
    Buffer,
  });
}
