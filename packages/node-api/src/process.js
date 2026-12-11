// `process`: an EventEmitter with the fixed facts of the sandbox. Nothing here reads the host.
import { Buffer } from "node:buffer";
import { EventEmitter } from "node:events";
import { CWD, nativeAddon, ops } from "./internal.js";

const decoder = new TextDecoder();

// What this run was started with (`startProcess`): the working directory, stdin, and the exit
// code once `process.exit` was called.
let cwd = CWD;
let stdinBytes = new Uint8Array(0);
let exited;

class Output {
  constructor(fd) {
    this.fd = fd;
    this.isTTY = false;
    this.writable = true;
    this.columns = 80;
  }
  write(chunk, encoding, cb) {
    if (typeof encoding === "function") cb = encoding;
    ops.op_trz_write(this.fd, typeof chunk === "string" ? chunk : decoder.decode(chunk));
    if (typeof cb === "function") queueMicrotask(() => cb(null));
    return true;
  }
  end(chunk, encoding, cb) {
    if (typeof chunk === "function") cb = chunk;
    else if (chunk !== undefined && chunk !== null) this.write(chunk, encoding);
    if (typeof cb === "function") queueMicrotask(cb);
    return this;
  }
  on() {
    return this;
  }
  once() {
    return this;
  }
  off() {
    return this;
  }
  emit() {
    return false;
  }
  removeListener() {
    return this;
  }
  getColorDepth() {
    return 1;
  }
  hasColors() {
    return false;
  }
}

const hrtime = (prev) => {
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
};
hrtime.bigint = () => BigInt(Math.round(performance.now() * 1e6));

class ExitError extends Error {
  constructor(code) {
    super(`process.exit(${code}) called`);
    this.code = code;
    exited = code;
  }
}

const process = Object.assign(new EventEmitter(), {
  title: "node",
  argv: ["/usr/local/bin/node"],
  argv0: "node",
  env: {},
  execArgv: [],
  execPath: "/usr/local/bin/node",
  exitCode: undefined,
  pid: 1,
  ppid: 0,
  platform: "linux",
  arch: "x64",
  version: "v22.0.0",
  versions: { node: "22.0.0", v8: "13.0", uv: "1.0", modules: "127" },
  release: { name: "node" },
  config: { variables: {} },
  features: {},
  noDeprecation: false,
  throwDeprecation: false,
  traceDeprecation: false,
  browser: false,
  cwd: () => cwd,
  chdir() {
    throw new Error("process.chdir() is not supported in the sandbox");
  },
  umask: () => 0o22,
  getuid: () => 0,
  getgid: () => 0,
  geteuid: () => 0,
  getegid: () => 0,
  nextTick: (fn, ...args) => queueMicrotask(() => fn(...args)),
  hrtime,
  uptime: () => performance.now() / 1000,
  memoryUsage: Object.assign(
    () => ({ rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0 }),
    { rss: () => 0 },
  ),
  cpuUsage: () => ({ user: 0, system: 0 }),
  resourceUsage: () => ({}),
  emitWarning(warning, type) {
    const name = typeof type === "string" ? type : (type?.type ?? warning?.name ?? "Warning");
    console.warn(`(node) ${name}: ${warning?.message ?? warning}`);
  },
  exit(code = process.exitCode ?? 0) {
    throw new ExitError(code);
  },
  abort() {
    throw new ExitError(134);
  },
  kill() {
    throw new Error("process.kill() is not supported in the sandbox");
  },
  binding(name) {
    throw new Error(`No such module: ${name}`);
  },
  dlopen(_module, filename) {
    throw nativeAddon(filename);
  },
  stdout: new Output(1),
  stderr: new Output(2),
  stdin: Object.assign(new EventEmitter(), {
    fd: 0,
    isTTY: false,
    readable: true,
    encoding: null,
    flowing: false,
    setEncoding(encoding) {
      this.encoding = encoding;
      return this;
    },
    // All of stdin is known up front: flowing sends it as one chunk, then "end".
    resume() {
      if (this.flowing) return this;
      this.flowing = true;
      queueMicrotask(() => {
        if (stdinBytes.length > 0) {
          this.emit("data", this.encoding ? decoder.decode(stdinBytes) : Buffer.from(stdinBytes));
        }
        this.emit("end");
        this.emit("close");
      });
      return this;
    },
    pause() {
      return this;
    },
    read() {
      return null;
    },
    async *[Symbol.asyncIterator]() {
      if (stdinBytes.length > 0) {
        yield this.encoding ? decoder.decode(stdinBytes) : Buffer.from(stdinBytes);
      }
    },
  }),
});

// Listening for data starts the flow, as in Node.
const stdinOn = process.stdin.on;
process.stdin.on = function on(event, listener) {
  stdinOn.call(this, event, listener);
  if (event === "data" || event === "readable" || event === "end") this.resume();
  return this;
};
process.stdin.addListener = process.stdin.on;

// Set up `process` for a `node` command: its arguments, environment, working directory and
// stdin.
export function startProcess({ argv, env, cwd: dir, stdin }) {
  process.argv = argv;
  process.argv0 = "node";
  process.env = { ...env };
  process.exitCode = undefined;
  cwd = dir;
  stdinBytes = stdin;
  exited = undefined;
}

// The bytes of stdin (`fs.readFileSync(0)`, `/dev/stdin`).
export function stdinContents() {
  return stdinBytes;
}

// The exit code of a run: `process.exit`'s, else 1 if it failed, else `process.exitCode`.
export function exitCode(failed) {
  if (exited !== undefined) return Number(exited) | 0;
  if (failed) return 1;
  return Number(process.exitCode ?? 0) | 0;
}

// Whether `process.exit` was called.
export function hasExited() {
  return exited !== undefined;
}

export default process;
