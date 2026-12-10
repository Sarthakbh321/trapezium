// `process`: an EventEmitter with the fixed facts of the sandbox. Nothing here reads the host.
import { EventEmitter } from "node:events";
import { CWD, ops } from "./internal.js";

const decoder = new TextDecoder();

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
  cwd: () => CWD,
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
  stdout: new Output(1),
  stderr: new Output(2),
  stdin: Object.assign(new EventEmitter(), {
    fd: 0,
    isTTY: false,
    readable: true,
    setEncoding() {
      return this;
    },
    resume() {
      queueMicrotask(() => this.emit("end"));
      return this;
    },
    pause() {
      return this;
    },
  }),
});

export default process;
