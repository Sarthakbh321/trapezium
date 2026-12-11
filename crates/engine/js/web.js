// trapezium guest web globals. The web platform (streams, URL, Blob, encoding, events,
// structuredClone, MessageChannel, fetch) is Deno's: deno_web and deno_fetch, loaded on first use.
// fetch's network ops are ours (crates/engine/src/fetch.rs), so a request is a host call checked
// against the network policy. Timers, performance, crypto.getRandomValues and the asset hooks
// Pyodide uses are ours too. Nothing reaches the host OS directly. Imported first by bootstrap.js,
// so the Node API layer can rely on these while it loads.
const core = globalThis.Deno.core;
const {
  op_trz_asset_read,
  op_trz_asset_read_text,
  op_trz_random_fill,
  op_trz_write,
  op_timer_now,
} = core.ops;

// Globals from Deno's extension scripts: [script, export names]. Each script loads (with what it
// needs) the first time one of its globals is read.
const DENO_GLOBALS = [
  ["ext:deno_web/00_url.js", ["URL", "URLSearchParams"]],
  ["ext:deno_web/01_urlpattern.js", ["URLPattern"]],
  ["ext:deno_web/01_dom_exception.js", ["DOMException"]],
  [
    "ext:deno_web/02_event.js",
    [
      "Event",
      "EventTarget",
      "CustomEvent",
      "ErrorEvent",
      "CloseEvent",
      "MessageEvent",
      "ProgressEvent",
      "PromiseRejectionEvent",
      "reportError",
    ],
  ],
  ["ext:deno_web/02_structured_clone.js", ["structuredClone"]],
  ["ext:deno_web/03_abort_signal.js", ["AbortController", "AbortSignal"]],
  ["ext:deno_web/05_base64.js", ["atob", "btoa"]],
  [
    "ext:deno_web/06_streams.js",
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
    ],
  ],
  [
    "ext:deno_web/08_text_encoding.js",
    ["TextEncoder", "TextDecoder", "TextEncoderStream", "TextDecoderStream"],
  ],
  ["ext:deno_web/09_file.js", ["Blob", "File"]],
  ["ext:deno_web/10_filereader.js", ["FileReader"]],
  ["ext:deno_web/13_message_port.js", ["MessageChannel", "MessagePort"]],
  ["ext:deno_web/01_broadcast_channel.js", ["BroadcastChannel"]],
  ["ext:deno_web/14_compression.js", ["CompressionStream", "DecompressionStream"]],
  ["ext:deno_fetch/20_headers.js", ["Headers"]],
  ["ext:deno_fetch/21_formdata.js", ["FormData"]],
  ["ext:deno_fetch/23_request.js", ["Request"]],
  ["ext:deno_fetch/23_response.js", ["Response"]],
  ["ext:deno_fetch/26_fetch.js", ["fetch"]],
  ["ext:deno_fetch/27_eventsource.js", ["EventSource"]],
];

for (const [script, names] of DENO_GLOBALS) {
  for (const name of names) {
    Object.defineProperty(globalThis, name, {
      configurable: true,
      enumerable: false,
      get() {
        const value = core.loadExtScript(script)[name];
        Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
        return value;
      },
      set(value) {
        Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
      },
    });
  }
}

// `WebAssembly.compileStreaming` / `instantiateStreaming` take a fetch Response: deno_fetch feeds
// its body to V8's streaming compiler.
core.setWasmStreamingCallback((source, rid) =>
  core.loadExtScript("ext:deno_fetch/26_fetch.js").handleWasmStreaming(source, rid),
);

const STDOUT = 1;
const STDERR = 2;

function format(args) {
  return args
    .map((a) => {
      if (typeof a === "string") return a;
      if (a instanceof Error) return a.stack ?? String(a);
      try {
        return JSON.stringify(a) ?? String(a);
      } catch {
        return String(a);
      }
    })
    .join(" ");
}

const console = {
  log: (...args) => op_trz_write(STDOUT, `${format(args)}\n`),
  info: (...args) => op_trz_write(STDOUT, `${format(args)}\n`),
  debug: (...args) => op_trz_write(STDOUT, `${format(args)}\n`),
  warn: (...args) => op_trz_write(STDERR, `${format(args)}\n`),
  error: (...args) => op_trz_write(STDERR, `${format(args)}\n`),
};

// Guest clocks tick in 100 microseconds, as browsers' do for pages without cross-origin isolation: fine
// enough for timing code, too coarse for timing side channels. (`process.hrtime` is built on this.)
const CLOCK_STEP_MS = 0.1;
const performance = {
  timeOrigin: 0,
  now: () => Math.floor(op_timer_now() / CLOCK_STEP_MS) * CLOCK_STEP_MS,
};

const crypto = {
  getRandomValues(array) {
    if (
      !ArrayBuffer.isView(array) ||
      array instanceof Float32Array ||
      array instanceof Float64Array
    ) {
      throw new TypeError("getRandomValues: expected an integer typed array");
    }
    if (array.byteLength > 65536) {
      throw new RangeError("getRandomValues: at most 65536 bytes");
    }
    op_trz_random_fill(new Uint8Array(array.buffer, array.byteOffset, array.byteLength));
    return array;
  },
};

function setTimeout(callback, delay = 0, ...args) {
  return core.createTimer(() => callback(...args), delay, undefined, false, true);
}
function setInterval(callback, delay = 0, ...args) {
  return core.createTimer(() => callback(...args), delay, undefined, true, true);
}
function clearTimeout(timer) {
  if (timer) core.cancelTimer(timer);
}

// `read` / `readbuffer` / `load` are the d8-style shell hooks. Pyodide (IN_SHELL) and Emscripten use them
// to read their own assets. They are served from the host's read-only asset store, never the disk.
function read(path, mode) {
  if (mode === "binary") return new Uint8Array(op_trz_asset_read(String(path)));
  return op_trz_asset_read_text(String(path));
}
function readbuffer(path) {
  const bytes = op_trz_asset_read(String(path));
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
}
// Pyodide only checks that `load` exists (to detect a shell host). Classic-script loading isn't offered.
function load(path) {
  throw new TypeError(`load(${JSON.stringify(String(path))}) is not supported`);
}

Object.assign(globalThis, {
  console,
  performance,
  crypto,
  setTimeout,
  setInterval,
  clearTimeout,
  clearInterval: clearTimeout,
  read,
  readbuffer,
  load,
  print: (...args) => op_trz_write(STDOUT, `${format(args)}\n`),
  printErr: (...args) => op_trz_write(STDERR, `${format(args)}\n`),
});
