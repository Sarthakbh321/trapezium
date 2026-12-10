// `util`: the vendored `util` package, with the newer helpers code commonly reaches for.
import vendored from "util-vendored";
import { builtin } from "./registry.js";

const util = { ...vendored };
util.inspect = vendored.inspect;
util.inspect.custom = Symbol.for("nodejs.util.inspect.custom");
util.inspect.defaultOptions = { depth: 2, colors: false };
util.types = {
  ...vendored.types,
  isPromise: (v) => v instanceof Promise,
  isAsyncFunction: (v) => typeof v === "function" && v.constructor?.name === "AsyncFunction",
};
// Node's current rules (the vendored `format` predates them): format specifiers in a leading
// string; every other argument appended, strings as they are and the rest through `inspect`.
const show = (a) => (typeof a === "string" ? a : vendored.inspect(a));
util.format = (...args) => {
  let i = 0;
  let out = "";
  if (typeof args[0] === "string") {
    const fmt = args[0];
    i = 1;
    out = fmt.replace(/%[sdifjoOc%]/g, (m) => {
      if (m === "%%") return "%";
      if (i >= args.length) return m;
      const a = args[i++];
      switch (m) {
        case "%s":
          return typeof a === "string" ? a : typeof a === "bigint" ? `${a}n` : show(a);
        case "%d":
        case "%i": {
          if (typeof a === "bigint") return `${a}n`;
          const n = Number(a);
          return String(m === "%i" ? Math.trunc(n) : n);
        }
        case "%f":
          return String(Number.parseFloat(a));
        case "%j":
          try {
            return JSON.stringify(a);
          } catch {
            return "[Circular]";
          }
        case "%c":
          return "";
        default:
          return vendored.inspect(a);
      }
    });
  }
  for (; i < args.length; i++) out += `${out === "" && i === 0 ? "" : " "}${show(args[i])}`;
  return out;
};
util.formatWithOptions = (_options, ...args) => util.format(...args);
util.TextEncoder = globalThis.TextEncoder;
util.TextDecoder = globalThis.TextDecoder;
util.stripVTControlCharacters = (s) =>
  // biome-ignore lint/suspicious/noControlCharactersInRegex: matching terminal escapes is the point
  String(s).replace(/\u001b\[[0-9;?]*[ -/]*[@-~]|\u001b\][^\u0007]*\u0007/g, "");
util.styleText = (_format, text) => String(text);
util.toUSVString = (s) => String(s).toWellFormed();
util.isDeepStrictEqual = (a, b) => {
  try {
    builtin("assert").deepStrictEqual(a, b);
    return true;
  } catch {
    return false;
  }
};
util.aborted = (signal) =>
  new Promise((resolve) => {
    if (signal.aborted) resolve();
    else signal.addEventListener("abort", () => resolve(), { once: true });
  });

export default util;
