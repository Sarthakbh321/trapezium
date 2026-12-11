// trapezium's Node API layer: the `node:*` built-ins, `require` and the Node globals. Bundled by
// build.mjs into crates/engine/js/generated/node-api.js and loaded by the engine's bootstrap.
//
// Pure-JS modules are vendored npm ports of Node's own (events, buffer, readable-stream, util,
// assert, string_decoder, path, url, querystring, punycode, zlib over pako, hashes from
// @noble/hashes). Anything that would touch the OS is ours, over the engine's ops: `fs` over the
// host's VFS, `process` and `os` with fixed values, `child_process` over the sandbox's shell, and
// stubs for threads and sockets.
// See ADR 0015.

import assert from "node:assert";
import * as bufferModule from "node:buffer";
import { Buffer } from "node:buffer";
import events from "node:events";
import path from "node:path";
import punycode from "node:punycode";
import querystring from "node:querystring";
import { StringDecoder } from "node:string_decoder";
import childProcess from "./child_process.js";
import crypto from "./crypto.js";
import fs from "./fs.js";
import * as httpClient from "./http.js";
import http2Constants from "./http2-constants.js";
import { codeError, unsupported } from "./internal.js";
import Module, { evalCommonJs, makeRequire, requireCjs, setMain } from "./module.js";
import os from "./os.js";
import process, { exitCode, hasExited, startProcess } from "./process.js";
import { builtin, builtinNames, isBuiltin, register } from "./registry.js";
import stream from "./stream.js";
import * as stubs from "./stubs.js";
import timers, { clearImmediate, setImmediate } from "./timers.js";
import url from "./url.js";
import util from "./util.js";
import zlib from "./zlib.js";

// ---- small modules

class AsyncLocalStorage {
  #store;
  getStore() {
    return this.#store;
  }
  // The store is visible for the synchronous part of `fn` and its microtasks scheduled before
  // `fn` returns; async context isn't tracked across later turns.
  run(store, fn, ...args) {
    const previous = this.#store;
    this.#store = store;
    try {
      return fn(...args);
    } finally {
      this.#store = previous;
    }
  }
  enterWith(store) {
    this.#store = store;
  }
  exit(fn, ...args) {
    return this.run(undefined, fn, ...args);
  }
  disable() {
    this.#store = undefined;
  }
  static bind(fn) {
    return fn;
  }
  static snapshot() {
    return (fn, ...args) => fn(...args);
  }
}

class AsyncResource {
  constructor(type) {
    this.type = type;
  }
  runInAsyncScope(fn, thisArg, ...args) {
    return fn.apply(thisArg, args);
  }
  bind(fn) {
    return fn.bind(this);
  }
  emitDestroy() {
    return this;
  }
  asyncId() {
    return 0;
  }
  triggerAsyncId() {
    return 0;
  }
  static bind(fn) {
    return fn;
  }
}

const asyncHooks = {
  AsyncLocalStorage,
  AsyncResource,
  createHook: () => ({ enable() {}, disable() {} }),
  executionAsyncId: () => 0,
  triggerAsyncId: () => 0,
  executionAsyncResource: () => ({}),
};

const channels = new Map();
class Channel {
  constructor(name) {
    this.name = name;
    this.subscribers = [];
  }
  get hasSubscribers() {
    return this.subscribers.length > 0;
  }
  subscribe(fn) {
    this.subscribers.push(fn);
  }
  unsubscribe(fn) {
    const i = this.subscribers.indexOf(fn);
    if (i !== -1) this.subscribers.splice(i, 1);
    return i !== -1;
  }
  publish(message) {
    for (const fn of [...this.subscribers]) fn(message, this.name);
  }
  bindStore() {}
  unbindStore() {}
  runStores(_data, fn, thisArg, ...args) {
    return fn.apply(thisArg, args);
  }
}
const channel = (name) => {
  if (!channels.has(name)) channels.set(name, new Channel(name));
  return channels.get(name);
};
const diagnosticsChannel = {
  channel,
  hasSubscribers: (name) => channels.get(name)?.hasSubscribers ?? false,
  subscribe: (name, fn) => channel(name).subscribe(fn),
  unsubscribe: (name, fn) => channel(name).unsubscribe(fn),
  tracingChannel: (name) => ({
    start: channel(`tracing:${name}:start`),
    end: channel(`tracing:${name}:end`),
    asyncStart: channel(`tracing:${name}:asyncStart`),
    asyncEnd: channel(`tracing:${name}:asyncEnd`),
    error: channel(`tracing:${name}:error`),
    hasSubscribers: false,
    subscribe() {},
    unsubscribe() {},
    traceSync: (fn, _ctx, thisArg, ...args) => fn.apply(thisArg, args),
    tracePromise: (fn, _ctx, thisArg, ...args) => fn.apply(thisArg, args),
    traceCallback: (fn, _pos, _ctx, thisArg, ...args) => fn.apply(thisArg, args),
  }),
  Channel,
};

const tty = {
  isatty: () => false,
  ReadStream: class {
    constructor() {
      throw unsupported("node:tty ReadStream");
    }
  },
  WriteStream: class {
    constructor() {
      throw unsupported("node:tty WriteStream");
    }
  },
};

class Console {
  constructor(stdout, stderr = stdout) {
    const out = typeof stdout?.write === "function" ? stdout : stdout?.stdout;
    const err = stderr?.write ? stderr : (stdout?.stderr ?? out);
    const line =
      (stream) =>
      (...args) =>
        stream.write(`${util.format(...args)}\n`);
    this.log = this.info = this.debug = line(out);
    this.warn = this.error = this.trace = line(err);
  }
}

const perfHooks = {
  performance: globalThis.performance,
  PerformanceObserver: class {
    observe() {}
    disconnect() {}
  },
  monitorEventLoopDelay: () => ({ enable() {}, disable() {}, percentile: () => 0, mean: 0 }),
  constants: {},
};

const v8 = {
  ...stubs.stub("v8", { functions: ["serialize", "deserialize", "writeHeapSnapshot"] }),
  getHeapStatistics: () => ({ total_heap_size: 0, used_heap_size: 0, heap_size_limit: 2 ** 31 }),
  getHeapSpaceStatistics: () => [],
  setFlagsFromString: () => {},
};

const readline = {
  ...stubs.stub("readline", { functions: ["createInterface"], classes: ["Interface"] }),
  clearLine: () => true,
  clearScreenDown: () => true,
  cursorTo: () => true,
  moveCursor: () => true,
  emitKeypressEvents: () => {},
};

// ---- the registry: every `node:*` name the sandbox serves

const sameAs = (name) => () => builtin(name);
const MODULES = {
  assert: () => assert,
  "assert/strict": () => assert.strict,
  async_hooks: () => asyncHooks,
  buffer: () => bufferModule,
  child_process: () => childProcess,
  cluster: stubs.cluster,
  console: () => ({ ...globalThis.console, Console }),
  constants: () => ({ ...os.constants, ...fs.constants, ...zlib.constants }),
  crypto: () => crypto,
  dgram: () => stubs.stub("dgram", { functions: ["createSocket"], classes: ["Socket"] }),
  diagnostics_channel: () => diagnosticsChannel,
  dns: stubs.dns,
  "dns/promises": () => builtin("dns").promises,
  events: () => events,
  fs: () => fs,
  "fs/promises": () => fs.promises,
  http: httpClient.http,
  http2: () =>
    stubs.stub("http2", {
      functions: ["connect", "createServer", "createSecureServer"],
      values: {
        constants: http2Constants,
        sensitiveHeaders: Symbol("nodejs.http2.sensitiveHeaders"),
      },
    }),
  https: httpClient.https,
  inspector: () =>
    stubs.stub("inspector", {
      functions: ["open", "url", "waitForDebugger"],
      classes: ["Session"],
    }),
  module: () => Module,
  net: stubs.net,
  os: () => os,
  path: () => path,
  "path/posix": () => path,
  perf_hooks: () => perfHooks,
  process: () => process,
  punycode: () => punycode,
  querystring: () => querystring,
  readline: () => readline,
  "readline/promises": sameAs("readline"),
  stream: () => stream,
  "stream/promises": () => stream.promises,
  // The WHATWG streams are the engine's (deno_web's), as Node's are its globals.
  "stream/web": () => streamWeb(),
  string_decoder: () => ({ StringDecoder }),
  timers: () => timers,
  "timers/promises": () => timers.promises,
  tls: () =>
    stubs.stub("tls", {
      functions: ["connect", "createServer", "createSecureContext"],
      classes: ["TLSSocket", "Server"],
    }),
  tty: () => tty,
  url: () => url,
  util: () => util,
  "util/types": () => util.types,
  v8: () => v8,
  vm: stubs.vm,
  worker_threads: stubs.workerThreads,
  zlib: () => zlib,
};
for (const [name, factory] of Object.entries(MODULES)) register(name, factory);

const streamWeb = () =>
  Object.fromEntries(
    [
      "ReadableStream",
      "ReadableStreamDefaultReader",
      "ReadableStreamBYOBReader",
      "ReadableStreamBYOBRequest",
      "ReadableByteStreamController",
      "ReadableStreamDefaultController",
      "TransformStream",
      "TransformStreamDefaultController",
      "WritableStream",
      "WritableStreamDefaultWriter",
      "WritableStreamDefaultController",
      "ByteLengthQueuingStrategy",
      "CountQueuingStrategy",
      "TextEncoderStream",
      "TextDecoderStream",
      "CompressionStream",
      "DecompressionStream",
    ].map((name) => [name, globalThis[name]]),
  );

// `globalThis.queueMicrotask` exists in V8; the Node globals (and the web event classes Node code
// expects) are added here.
export function install() {
  Object.assign(globalThis, {
    global: globalThis,
    process,
    Buffer,
    setImmediate,
    clearImmediate,
  });
}

export const format = (...args) => util.format(...args);
export {
  builtin,
  builtinNames,
  codeError,
  evalCommonJs,
  exitCode,
  hasExited,
  isBuiltin,
  makeRequire,
  requireCjs,
  setMain,
  startProcess,
};
