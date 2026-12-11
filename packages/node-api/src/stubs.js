// Built-ins for capabilities the sandbox doesn't offer (processes, threads, sockets, a second
// isolate). They load, so packages that only mention them still work, and fail when used.
import { EventEmitter } from "node:events";
import { core, unsupported } from "./internal.js";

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

// Message ports in this isolate are the engine's (deno_web's); only threads are missing.
export const workerThreads = () =>
  stub("worker_threads", {
    functions: ["receiveMessageOnPort", "markAsUntransferable", "moveMessagePortToContext"],
    classes: ["Worker"],
    values: {
      MessageChannel: globalThis.MessageChannel,
      MessagePort: globalThis.MessagePort,
      BroadcastChannel: globalThis.BroadcastChannel,
      markAsUncloneable: (value) =>
        core.loadExtScript("ext:deno_web/13_message_port.js").markAsUncloneable(value),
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
