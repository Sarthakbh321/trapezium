// Built-ins for capabilities the sandbox doesn't offer (processes, threads, sockets, a second
// isolate). They load, so packages that only mention them still work, and fail when used.
import { EventEmitter } from "node:events";
import { unsupported } from "./internal.js";

// What the sandbox denies by design, as `module name` (`module *` for the whole module), and the
// documented error each throws. Everything else a stub lists is just not implemented.
const DENIED = {
  process_spawn_denied: [
    "child_process *",
    "cluster fork",
    "cluster setupPrimary",
    "cluster setupMaster",
    "worker_threads Worker",
  ],
  listen_denied: [
    "http createServer",
    "http Server",
    "http2 createServer",
    "http2 createSecureServer",
    "net createServer",
    "net Server",
    "tls createServer",
    "tls Server",
  ],
  network_denied: [
    "http request",
    "http get",
    "http Agent",
    "http ClientRequest",
    "http2 connect",
    "net connect",
    "net createConnection",
    "net Socket",
    "tls connect",
    "tls TLSSocket",
    "dgram *",
    "dns *",
    "dns/promises *",
  ],
};

function deniedCode(module, name) {
  for (const [code, entries] of Object.entries(DENIED)) {
    if (entries.includes(`${module} ${name}`) || entries.includes(`${module} *`)) return code;
  }
  return undefined;
}

function thrower(module, name) {
  return () => {
    throw unsupported(`node:${module} ${name}()`, deniedCode(module, name));
  };
}

function notAvailableClass(module, name) {
  return class {
    constructor() {
      throw unsupported(`node:${module} ${name}`, deniedCode(module, name));
    }
  };
}

// A module whose listed functions and classes all throw when used.
export function stub(module, { functions = [], classes = [], values = {} } = {}) {
  const out = { ...values };
  for (const fn of functions) out[fn] = thrower(module, fn);
  for (const cls of classes) out[cls] = notAvailableClass(module, cls);
  return out;
}

const STATUS_CODES = {
  200: "OK",
  201: "Created",
  204: "No Content",
  301: "Moved Permanently",
  302: "Found",
  304: "Not Modified",
  400: "Bad Request",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  500: "Internal Server Error",
};
const METHODS = ["DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT"];

export const http = () =>
  stub("http", {
    functions: ["request", "get", "createServer"],
    classes: [
      "Agent",
      "Server",
      "ClientRequest",
      "IncomingMessage",
      "ServerResponse",
      "OutgoingMessage",
    ],
    values: { STATUS_CODES, METHODS, globalAgent: {}, maxHeaderSize: 16384 },
  });

export const net = () =>
  stub("net", {
    functions: ["connect", "createConnection", "createServer"],
    classes: ["Socket", "Server", "BlockList", "SocketAddress"],
    values: {
      isIP: (s) => (/^\d+\.\d+\.\d+\.\d+$/.test(s) ? 4 : String(s).includes(":") ? 6 : 0),
      isIPv4: (s) => /^\d+\.\d+\.\d+\.\d+$/.test(s),
      isIPv6: (s) => String(s).includes(":"),
    },
  });

export const childProcess = () =>
  stub("child_process", {
    functions: ["spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync", "fork"],
    classes: ["ChildProcess"],
  });

export const workerThreads = () =>
  stub("worker_threads", {
    functions: ["receiveMessageOnPort", "markAsUntransferable", "moveMessagePortToContext"],
    classes: ["Worker", "MessageChannel", "MessagePort", "BroadcastChannel"],
    values: {
      isMainThread: true,
      parentPort: null,
      workerData: null,
      threadId: 0,
      resourceLimits: {},
      SHARE_ENV: Symbol("SHARE_ENV"),
      getEnvironmentData: () => undefined,
      setEnvironmentData: () => {},
    },
  });

export const vm = () =>
  stub("vm", {
    functions: [
      "runInNewContext",
      "runInContext",
      "runInThisContext",
      "createContext",
      "compileFunction",
    ],
    classes: ["Script", "SourceTextModule"],
    values: { isContext: () => false },
  });

export const dns = () =>
  stub("dns", {
    functions: ["lookup", "resolve", "resolve4", "resolve6", "reverse", "lookupService"],
    classes: ["Resolver"],
    values: {
      promises: stub("dns/promises", {
        functions: ["lookup", "resolve", "resolve4", "resolve6", "reverse"],
      }),
    },
  });

export const cluster = () =>
  Object.assign(
    new EventEmitter(),
    stub("cluster", { functions: ["fork", "setupPrimary", "setupMaster"] }),
    {
      isPrimary: true,
      isMaster: true,
      isWorker: false,
      workers: {},
    },
  );
