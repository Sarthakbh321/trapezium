// `child_process`: each process is a shell script run to completion in a new worker, which the host
// starts over the same files (`op_trz_spawn`), with the commands a script has: `node`, `python`,
// `npm`, `npx`, `pip`, the shell's own. See ADR 0023.
//
// A process runs when it starts (sync functions) or on the next turn of the event loop, once
// anything written to its stdin has ended (`spawn`, `exec`, `execFile`). Its output arrives when it
// ends, not streamed; there is no IPC channel, so `fork` isn't available.
import { Buffer } from "node:buffer";
import { EventEmitter } from "node:events";
import path from "node:path";
import fs from "./fs.js";
import { codeError, ops, unsupported } from "./internal.js";
import process from "./process.js";
import stream from "./stream.js";
import util from "./util.js";

// Node's default `maxBuffer` for exec, execFile and the sync functions.
const MAX_BUFFER = 1024 * 1024;

let nextPid = 1000;

const quote = (s) => (/^[A-Za-z0-9_\-.,/:=@%+]+$/.test(s) ? s : `'${s.replaceAll("'", "'\\''")}'`);

function normalizeArgs(args, options) {
  if (!Array.isArray(args)) {
    options = args;
    args = [];
  }
  return [args.map(String), { ...(options ?? {}) }];
}

function bytes(input, encoding) {
  if (input === undefined || input === null) return new Uint8Array(0);
  if (typeof input === "string") return Buffer.from(input, encoding);
  if (ArrayBuffer.isView(input))
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  throw codeError(
    TypeError,
    "ERR_INVALID_ARG_TYPE",
    'The "input" argument must be a string, Buffer or TypedArray',
  );
}

// stdio as [stdin, stdout, stderr], each "pipe", "inherit" or "ignore".
function stdioOf(stdio, defaults = ["pipe", "pipe", "pipe"]) {
  if (typeof stdio === "string") return [stdio, stdio, stdio];
  if (!Array.isArray(stdio)) return defaults;
  return [0, 1, 2].map((i) => {
    const s = stdio[i];
    if (s === undefined || s === null) return defaults[i];
    if (s === process.stdout || s === process.stderr || s === process.stdin || s === i)
      return "inherit";
    return typeof s === "string" ? s : "pipe";
  });
}

function script(file, args, shell) {
  // This runtime's own path is `node` (packages start node with process.execPath).
  if (file === process.execPath) file = "node";
  if (shell) return [file, ...args].join(" ");
  return [file, ...args].map(quote).join(" ");
}

// Magic numbers of native executables (ELF, Mach-O, PE) and WebAssembly modules.
const NATIVE = [
  [0x7f, 0x45, 0x4c, 0x46],
  [0xcf, 0xfa, 0xed, 0xfe],
  [0xce, 0xfa, 0xed, 0xfe],
  [0xca, 0xfe, 0xba, 0xbe],
  [0x4d, 0x5a],
  [0x00, 0x61, 0x73, 0x6d],
];

// A program named by path that is a native executable: it can't run here, and says so (the shell
// would try to read it as a script).
function checkNative(file, options) {
  if (options.shell || !file.includes("/")) return;
  let head;
  try {
    head = fs.readFileSync(path.resolve(process.cwd(), options.cwd ?? ".", file)).subarray(0, 4);
  } catch {
    return;
  }
  if (NATIVE.some((magic) => magic.every((b, i) => head[i] === b))) {
    throw codeError(
      Error,
      "process_spawn_denied",
      `${file} is a native program, which can't run in the sandbox (process_spawn_denied); only scripts and the sandbox's commands run`,
    );
  }
}

// Run to completion: { stdout, stderr, status, timedOut } (bytes), or throws why it couldn't run.
function run(fn, file, args, options, input) {
  checkNative(file, options);
  const env = options.env ?? process.env;
  const request = {
    script: script(file, args, options.shell),
    cwd: path.resolve(process.cwd(), options.cwd ?? "."),
    env: Object.entries(env)
      .filter(([, v]) => v !== undefined)
      .map(([k, v]) => [k, String(v)]),
    timeoutMs: options.timeout > 0 ? Math.ceil(options.timeout) : undefined,
  };
  try {
    return ops.op_trz_spawn(request, input);
  } catch (e) {
    if (/^\[not_supported\]/.test(e?.message ?? "")) {
      throw unsupported(`node:child_process ${fn}()`, "process_spawn_denied");
    }
    throw e;
  }
}

// The shell's "not found" for the program itself: Node's ENOENT (a command a shell line runs that
// isn't there is exit 127, as in Node).
function notFound(file, result, shell) {
  if (shell || result.status !== 127) return false;
  const err = Buffer.from(result.stderr).toString();
  return (
    err.includes(`${file}: command not found`) || err.includes(`${file}: No such file or directory`)
  );
}

function enoent(syscall, file, args) {
  const err = codeError(Error, "ENOENT", `${syscall} ${file} ENOENT (command_not_found)`);
  err.errno = -2;
  err.syscall = `${syscall} ${file}`;
  err.path = file;
  err.spawnargs = args;
  return err;
}

function decode(buf, encoding) {
  const b = Buffer.from(buf);
  return encoding && encoding !== "buffer" ? b.toString(encoding) : b;
}

// Apply stdio and maxBuffer to one output: what the caller gets back (null when not piped).
function deliver(buf, mode, target, maxBuffer) {
  if (mode === "inherit") {
    if (buf.length > 0) target.write(Buffer.from(buf).toString());
    return [null, false];
  }
  if (mode !== "pipe") return [null, false];
  if (buf.length > maxBuffer) return [buf.subarray(0, maxBuffer), true];
  return [buf, false];
}

// ---- synchronous

export function spawnSync(file, args, options) {
  [args, options] = normalizeArgs(args, options);
  const stdio = stdioOf(options.stdio);
  const maxBuffer = options.maxBuffer ?? MAX_BUFFER;
  const pid = nextPid++;
  const result = run("spawnSync", file, args, options, bytes(options.input, options.encoding));
  if (notFound(file, result, options.shell)) {
    return {
      pid: 0,
      output: null,
      stdout: null,
      stderr: null,
      status: null,
      signal: null,
      error: enoent("spawnSync", file, args),
    };
  }
  const [out, outOver] = deliver(result.stdout, stdio[1], process.stdout, maxBuffer);
  const [err, errOver] = deliver(result.stderr, stdio[2], process.stderr, maxBuffer);
  const stdout = out && decode(out, options.encoding);
  const stderr = err && decode(err, options.encoding);
  const res = {
    pid,
    output: [null, stdout, stderr],
    stdout,
    stderr,
    status: result.timedOut ? null : result.status,
    signal: result.timedOut ? (options.killSignal ?? "SIGTERM") : null,
  };
  if (result.timedOut) {
    res.error = codeError(Error, "ETIMEDOUT", `spawnSync ${file} ETIMEDOUT`);
    res.error.errno = -110;
  } else if (outOver || errOver) {
    res.error = codeError(Error, "ENOBUFS", `spawnSync ${file} ENOBUFS`);
    res.error.errno = -105;
  }
  return res;
}

function checkSync(res, command, file, args) {
  if (res.error && res.error.code !== "ENOBUFS") {
    Object.assign(res.error, {
      pid: res.pid,
      status: res.status,
      signal: res.signal,
      output: res.output,
      stdout: res.stdout,
      stderr: res.stderr,
    });
    throw res.error;
  }
  if (res.status !== 0 || res.error) {
    const detail = res.stderr && res.stderr.length > 0 ? `\n${res.stderr.toString()}` : "";
    const err = res.error ?? new Error(`Command failed: ${command}${detail}`);
    Object.assign(err, {
      pid: res.pid,
      status: res.status,
      signal: res.signal,
      output: res.output,
      stdout: res.stdout,
      stderr: res.stderr,
    });
    if (file !== undefined) Object.assign(err, { path: file, spawnargs: args });
    throw err;
  }
  return res.stdout;
}

// stderr goes to the parent's unless stdio says otherwise, as in Node.
const SYNC_STDIO = ["pipe", "pipe", "inherit"];

export function execSync(command, options) {
  options = { ...(options ?? {}) };
  const res = spawnSync(String(command), [], {
    ...options,
    shell: options.shell ?? true,
    stdio: stdioOf(options.stdio, SYNC_STDIO),
  });
  return checkSync(res, command);
}

export function execFileSync(file, args, options) {
  [args, options] = normalizeArgs(args, options);
  const res = spawnSync(file, args, { ...options, stdio: stdioOf(options.stdio, SYNC_STDIO) });
  return checkSync(res, [file, ...args].join(" "), file, args);
}

// ---- asynchronous

export class ChildProcess extends EventEmitter {
  constructor() {
    super();
    this.pid = undefined;
    this.exitCode = null;
    this.signalCode = null;
    this.killed = false;
    this.connected = false;
    this.stdin = null;
    this.stdout = null;
    this.stderr = null;
    this.stdio = [null, null, null];
    this.spawnfile = undefined;
    this.spawnargs = [];
    this.#pending = true;
  }
  #pending;
  // Before it has run, a process can be stopped: it never runs, and exits with the signal.
  kill(signal = "SIGTERM") {
    if (!this.#pending) return false;
    this.#pending = false;
    this.killed = true;
    queueMicrotask(() => this.#finish(null, signal));
    return true;
  }
  ref() {
    return this;
  }
  unref() {
    return this;
  }
  disconnect() {}
  send() {
    throw unsupported("node:child_process IPC (send)");
  }
  [Symbol.dispose]() {
    this.kill();
  }
  // Called by spawn: run once stdin is done, unless killed first.
  _start(file, args, options) {
    this.spawnfile = file;
    this.spawnargs = [file, ...args];
    const stdio = stdioOf(options.stdio);
    const input = [];
    let wrote = false;
    if (stdio[0] === "pipe") {
      this.stdin = new stream.Writable({
        write(chunk, encoding, cb) {
          wrote = true;
          input.push(Buffer.from(chunk, encoding));
          cb();
        },
      });
    }
    for (const [i, name] of [
      [1, "stdout"],
      [2, "stderr"],
    ]) {
      if (stdio[i] === "pipe") this[name] = new stream.Readable({ read() {} });
    }
    this.stdio = [this.stdin, this.stdout, this.stderr];
    const go = () => {
      if (!this.#pending) return;
      this.#pending = false;
      let result;
      try {
        result = run("spawn", file, args, options, Buffer.concat(input));
      } catch (e) {
        this.emit("error", e);
        return;
      }
      if (notFound(file, result, options.shell)) {
        this.emit("error", enoent("spawn", file, args));
        this.#finish(-2, null);
        return;
      }
      this.pid = this.pid ?? nextPid++;
      for (const [i, name, target] of [
        [1, "stdout", process.stdout],
        [2, "stderr", process.stderr],
      ]) {
        const buf = result[name];
        if (stdio[i] === "inherit" && buf.length > 0) target.write(Buffer.from(buf).toString());
        if (this[name]) {
          if (buf.length > 0) this[name].push(Buffer.from(buf));
          this[name].push(null);
        }
      }
      if (result.timedOut) {
        this.killed = true;
        this.#finish(null, options.killSignal ?? "SIGTERM");
      } else this.#finish(result.status, null);
    };
    this.pid = nextPid++;
    queueMicrotask(() => this.emit("spawn"));
    setTimeout(() => {
      // Wait for stdin to end if anything was written to it.
      if (this.stdin && wrote && !this.stdin.writableFinished) this.stdin.once("finish", go);
      else go();
    }, 0);
  }
  #finish(code, signal) {
    this.exitCode = code;
    this.signalCode = signal;
    this.emit("exit", code, signal);
    const open = [this.stdout, this.stderr].filter((s) => s && !s.readableEnded);
    let left = open.length;
    const close = () => this.emit("close", code, signal);
    if (left === 0) {
      setTimeout(close, 0);
      return;
    }
    for (const s of open) {
      s.once("end", () => --left === 0 && close());
      s.once("close", () => left > 0 && --left === 0 && close());
      // Output nobody reads still ends the process.
      if (s.listenerCount("data") === 0 && !s.readableFlowing) s.resume();
    }
  }
}

export function spawn(file, args, options) {
  [args, options] = normalizeArgs(args, options);
  const child = new ChildProcess();
  child._start(String(file), args, options);
  return child;
}

// Collect a process's output for exec/execFile's callback.
function collect(child, command, options, callback) {
  const encoding = options.encoding ?? "utf8";
  const maxBuffer = options.maxBuffer ?? MAX_BUFFER;
  const out = [];
  const err = [];
  child.stdout?.on("data", (c) => out.push(c));
  child.stderr?.on("data", (c) => err.push(c));
  let failed;
  child.on("error", (e) => {
    failed = e;
  });
  child.on("close", (code, signal) => {
    let stdout = Buffer.concat(out);
    let stderr = Buffer.concat(err);
    let error = failed ?? null;
    if (!error && (stdout.length > maxBuffer || stderr.length > maxBuffer)) {
      stdout = stdout.subarray(0, maxBuffer);
      stderr = stderr.subarray(0, maxBuffer);
      error = codeError(
        RangeError,
        "ERR_CHILD_PROCESS_STDIO_MAXBUFFER",
        "stdout maxBuffer length exceeded",
      );
    }
    const so = decode(stdout, encoding);
    const se = decode(stderr, encoding);
    if (!error && (code !== 0 || signal)) {
      error = new Error(`Command failed: ${command}${se.length > 0 ? `\n${se}` : ""}`);
      Object.assign(error, { code, killed: child.killed, signal, cmd: command });
    }
    if (error) Object.assign(error, { stdout: so, stderr: se });
    callback?.(error, so, se);
  });
  return child;
}

function splitCallback(options, callback) {
  return typeof options === "function" ? [{}, options] : [{ ...(options ?? {}) }, callback];
}

export function exec(command, options, callback) {
  [options, callback] = splitCallback(options, callback);
  const child = spawn(String(command), [], { ...options, shell: options.shell ?? true });
  return collect(child, command, options, callback);
}

export function execFile(file, args, options, callback) {
  if (typeof args === "function") [args, options, callback] = [[], {}, args];
  else if (!Array.isArray(args)) [args, options, callback] = [[], args, options];
  [options, callback] = splitCallback(options, callback);
  const child = spawn(file, args, options);
  return collect(child, [file, ...args].join(" "), options, callback);
}

// util.promisify(exec) / (execFile) resolve with { stdout, stderr }, as in Node.
for (const fn of [exec, execFile]) {
  Object.defineProperty(fn, util.promisify.custom, {
    value: (...args) => {
      let child;
      const promise = new Promise((resolve, reject) => {
        child = fn(...args, (error, stdout, stderr) =>
          error ? reject(error) : resolve({ stdout, stderr }),
        );
      });
      promise.child = child;
      return promise;
    },
  });
}

export function fork(modulePath) {
  throw unsupported(
    `node:child_process fork() (${modulePath}: an IPC channel between processes; run it with spawn("node", ...) instead)`,
  );
}

export default {
  ChildProcess,
  exec,
  execFile,
  execFileSync,
  execSync,
  fork,
  spawn,
  spawnSync,
  _forkChild() {},
};
