// trapezium guest bootstrap: the small set of web globals that guests (and Pyodide) expect.
// Every capability here is one of our ops. Nothing reaches the host OS directly.
import { install as installNode } from "ext:trapezium/node.js";

const core = globalThis.Deno.core;
const {
  op_trz_asset_read,
  op_trz_asset_read_text,
  op_trz_decode,
  op_trz_random_fill,
  op_trz_write,
  op_timer_now,
} = core.ops;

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

class TextEncoder {
  get encoding() {
    return "utf-8";
  }
  encode(input = "") {
    return core.encode(String(input));
  }
  encodeInto(input, dest) {
    const bytes = core.encode(String(input));
    const n = Math.min(bytes.length, dest.length);
    dest.set(bytes.subarray(0, n));
    return { read: input.length, written: n };
  }
}

class TextDecoder {
  #label;
  #fatal;
  #ignoreBOM;
  constructor(label = "utf-8", options = {}) {
    this.#label = String(label);
    this.#fatal = Boolean(options.fatal);
    this.#ignoreBOM = Boolean(options.ignoreBOM);
  }
  get encoding() {
    return this.#label;
  }
  decode(input) {
    if (input === undefined) return "";
    let view = input;
    if (input instanceof ArrayBuffer) {
      view = new Uint8Array(input);
    } else if (ArrayBuffer.isView(input) && !(input instanceof Uint8Array)) {
      view = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
    }
    // Views over a WebAssembly.Memory (or other shared) buffer can't be passed to ops as-is.
    if (view.buffer instanceof ArrayBuffer && view.buffer.resizable !== true) {
      return op_trz_decode(this.#label, this.#fatal, this.#ignoreBOM, view);
    }
    return op_trz_decode(this.#label, this.#fatal, this.#ignoreBOM, view.slice());
  }
}

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function btoa(data) {
  const s = String(data);
  let out = "";
  for (let i = 0; i < s.length; i += 3) {
    const a = s.charCodeAt(i);
    const b = s.charCodeAt(i + 1);
    const c = s.charCodeAt(i + 2);
    if (a > 255 || b > 255 || c > 255)
      throw new DOMException("Invalid character", "InvalidCharacterError");
    const n = (a << 16) | ((b || 0) << 8) | (c || 0);
    out += B64[n >> 18] + B64[(n >> 12) & 63];
    out += i + 1 < s.length ? B64[(n >> 6) & 63] : "=";
    out += i + 2 < s.length ? B64[n & 63] : "=";
  }
  return out;
}

function atob(data) {
  const s = String(data)
    .replace(/[\t\n\f\r ]/g, "")
    .replace(/={1,2}$/, "");
  if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) {
    throw new DOMException("Invalid character", "InvalidCharacterError");
  }
  let out = "";
  let bits = 0;
  let acc = 0;
  for (const ch of s) {
    acc = (acc << 6) | B64.indexOf(ch);
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out += String.fromCharCode((acc >> bits) & 255);
    }
  }
  return out;
}

class DOMException extends Error {
  constructor(message = "", name = "Error") {
    super(message);
    this.name = name;
  }
}

const performance = {
  timeOrigin: 0,
  now: () => op_timer_now(),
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
  atob,
  btoa,
  DOMException,
  TextEncoder,
  TextDecoder,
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

installNode();

// Guests must not see deno_core's internals (and Pyodide would otherwise detect "Deno").
delete globalThis.Deno;
delete globalThis.__bootstrap;
