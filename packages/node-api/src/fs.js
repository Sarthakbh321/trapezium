// `fs` over the host's VFS. Every call goes to the host, where writes are checked against the
// sandbox's limits (a full filesystem is `ENOSPC`). File descriptors are buffered here and written
// back on close or fsync.
import { Buffer } from "node:buffer";
import path from "node:path";
import { Readable, Writable } from "readable-stream";
import { call, hostError, ops } from "./internal.js";
import { stdinContents } from "./process.js";
import { fileURLToPath } from "./url.js";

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
} = ops;
function toPath(p) {
  if (typeof URL === "function" && p instanceof URL) return fileURLToPath(p);
  if (typeof p !== "string") p = String(p);
  return path.resolve(p);
}

function fsError(code, syscall, p) {
  return hostError(new Error(`[${code}] `), syscall, p);
}

function toBytes(data, encoding) {
  if (typeof data === "string") return Buffer.from(data, encoding ?? "utf8");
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

// ---- streams: real Node streams (vendored readable-stream) over the descriptors above

const CHUNK = 64 * 1024;

class WriteStream extends Writable {
  constructor(p, options = {}) {
    if (typeof options === "string") options = { encoding: options };
    super({ decodeStrings: true, defaultEncoding: options.encoding ?? "utf8" });
    this.path = p;
    this.bytesWritten = 0;
    this.pending = true;
    this.fd = null;
    try {
      this.fd = options.fd ?? openSync(p, options.flags ?? "w");
    } catch (e) {
      queueMicrotask(() => this.destroy(e));
      return;
    }
    if (options.start !== undefined) this.pos = options.start;
    queueMicrotask(() => {
      this.pending = false;
      this.emit("open", this.fd);
      this.emit("ready");
    });
  }
  _write(chunk, _encoding, cb) {
    try {
      const n = writeSync(this.fd, chunk, 0, chunk.length, this.pos);
      if (this.pos !== undefined) this.pos += n;
      this.bytesWritten += n;
    } catch (e) {
      cb(e);
      return;
    }
    cb();
  }
  _final(cb) {
    this.#close(cb);
  }
  _destroy(err, cb) {
    this.#close((e) => cb(err ?? e));
  }
  #close(cb) {
    if (this.fd === null) {
      cb();
      return;
    }
    const fd = this.fd;
    this.fd = null;
    try {
      closeSync(fd);
    } catch (e) {
      cb(e);
      return;
    }
    cb();
  }
  close(cb) {
    if (cb) this.once("close", cb);
    this.end();
  }
}

class ReadStream extends Readable {
  constructor(p, options = {}) {
    if (typeof options === "string") options = { encoding: options };
    super({ encoding: options.encoding, highWaterMark: options.highWaterMark ?? CHUNK });
    this.path = p;
    this.bytesRead = 0;
    this.pending = true;
    this.pos = options.start ?? 0;
    this.end = options.end === undefined ? Number.POSITIVE_INFINITY : options.end + 1;
    this.fd = null;
    try {
      this.fd = options.fd ?? openSync(p, options.flags ?? "r");
    } catch (e) {
      queueMicrotask(() => this.destroy(e));
      return;
    }
    queueMicrotask(() => {
      this.pending = false;
      this.emit("open", this.fd);
      this.emit("ready");
    });
  }
  _read(size) {
    const want = Math.min(size, this.end - this.pos);
    if (want <= 0) {
      this.push(null);
      return;
    }
    const buf = Buffer.allocUnsafe(want);
    let n;
    try {
      n = readSync(this.fd, buf, 0, want, this.pos);
    } catch (e) {
      this.destroy(e);
      return;
    }
    this.pos += n;
    this.bytesRead += n;
    this.push(n > 0 ? buf.subarray(0, n) : null);
  }
  _destroy(err, cb) {
    if (this.fd !== null) {
      const fd = this.fd;
      this.fd = null;
      try {
        closeSync(fd);
      } catch (e) {
        cb(err ?? e);
        return;
      }
    }
    cb(err);
  }
  close(cb) {
    if (cb) this.once("close", cb);
    this.destroy();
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
    if (p === 0 || p === "/dev/stdin") {
      buf = Buffer.from(stdinContents());
    } else if (typeof p === "number") {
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
      const random = globalThis.crypto.getRandomValues(new Uint8Array(6));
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
export default fs;
