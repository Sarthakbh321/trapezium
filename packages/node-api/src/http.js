// `http` and `https` clients over the host's network: each request is one host call
// (op_trz_http) that the host checks against the network policy and makes itself. The whole
// response comes back at once, so bodies aren't streamed from the network. Servers stay denied
// (listen_denied). See ADR 0022.
import { Buffer } from "node:buffer";
import { EventEmitter } from "node:events";
import { Readable, Writable } from "readable-stream";
import { codeError, ops } from "./internal.js";
import { stub } from "./stubs.js";

const { op_trz_http } = ops;

export const STATUS_CODES = {
  100: "Continue",
  101: "Switching Protocols",
  102: "Processing",
  103: "Early Hints",
  200: "OK",
  201: "Created",
  202: "Accepted",
  203: "Non-Authoritative Information",
  204: "No Content",
  205: "Reset Content",
  206: "Partial Content",
  207: "Multi-Status",
  208: "Already Reported",
  226: "IM Used",
  300: "Multiple Choices",
  301: "Moved Permanently",
  302: "Found",
  303: "See Other",
  304: "Not Modified",
  305: "Use Proxy",
  307: "Temporary Redirect",
  308: "Permanent Redirect",
  400: "Bad Request",
  401: "Unauthorized",
  402: "Payment Required",
  403: "Forbidden",
  404: "Not Found",
  405: "Method Not Allowed",
  406: "Not Acceptable",
  407: "Proxy Authentication Required",
  408: "Request Timeout",
  409: "Conflict",
  410: "Gone",
  411: "Length Required",
  412: "Precondition Failed",
  413: "Payload Too Large",
  414: "URI Too Long",
  415: "Unsupported Media Type",
  416: "Range Not Satisfiable",
  417: "Expectation Failed",
  418: "I'm a Teapot",
  421: "Misdirected Request",
  422: "Unprocessable Entity",
  423: "Locked",
  424: "Failed Dependency",
  425: "Too Early",
  426: "Upgrade Required",
  428: "Precondition Required",
  429: "Too Many Requests",
  431: "Request Header Fields Too Large",
  451: "Unavailable For Legal Reasons",
  500: "Internal Server Error",
  501: "Not Implemented",
  502: "Bad Gateway",
  503: "Service Unavailable",
  504: "Gateway Timeout",
  505: "HTTP Version Not Supported",
  506: "Variant Also Negotiates",
  507: "Insufficient Storage",
  508: "Loop Detected",
  509: "Bandwidth Limit Exceeded",
  510: "Not Extended",
  511: "Network Authentication Required",
};

export const METHODS = [
  "ACL",
  "BIND",
  "CHECKOUT",
  "CONNECT",
  "COPY",
  "DELETE",
  "GET",
  "HEAD",
  "LINK",
  "LOCK",
  "M-SEARCH",
  "MERGE",
  "MKACTIVITY",
  "MKCALENDAR",
  "MKCOL",
  "MOVE",
  "NOTIFY",
  "OPTIONS",
  "PATCH",
  "POST",
  "PROPFIND",
  "PROPPATCH",
  "PURGE",
  "PUT",
  "QUERY",
  "REBIND",
  "REPORT",
  "SEARCH",
  "SOURCE",
  "SUBSCRIBE",
  "TRACE",
  "UNBIND",
  "UNLINK",
  "UNLOCK",
  "UNSUBSCRIBE",
];

// Host-call errors arrive as "[code] message".
export function networkError(e, url) {
  const match = /^\[([a-z_]+)\] ([\s\S]*)$/.exec(e?.message ?? "");
  if (!match) return e;
  const [, code, message] = match;
  if (code === "network_denied") {
    return codeError(Error, code, `${message} (network_denied)`);
  }
  const err = codeError(Error, code === "network" ? "ECONNREFUSED" : code, message);
  if (/timed out$/.test(message)) err.code = "ETIMEDOUT";
  else if (/host not found$/.test(message)) err.code = "ENOTFOUND";
  if (url) err.url = url;
  return err;
}

// Make a request on the host: the whole response, or a thrown Node-style error.
export function hostRequest({ method, url, headers, body, follow }) {
  try {
    return op_trz_http({ method, url, headers, follow }, body ?? new Uint8Array(0));
  } catch (e) {
    throw networkError(e, url);
  }
}

class Agent extends EventEmitter {
  constructor(options = {}) {
    super();
    this.options = { ...options };
    this.keepAlive = Boolean(options.keepAlive);
    this.maxSockets = options.maxSockets ?? Number.POSITIVE_INFINITY;
    this.maxFreeSockets = options.maxFreeSockets ?? 256;
    this.maxTotalSockets = options.maxTotalSockets ?? Number.POSITIVE_INFINITY;
    this.sockets = {};
    this.freeSockets = {};
    this.requests = {};
    this.defaultPort = options.defaultPort ?? 80;
    this.protocol = options.protocol ?? "http:";
  }
  destroy() {}
  getName(options = {}) {
    return `${options.host ?? "localhost"}:${options.port ?? ""}:${options.localAddress ?? ""}`;
  }
}

// What request() gets a socket as: enough for code that sets options or listens on it.
class FakeSocket extends EventEmitter {
  constructor(host) {
    super();
    this.remoteAddress = undefined;
    this.remotePort = undefined;
    this.servername = host;
    this.encrypted = false;
    this.authorized = true;
    this.connecting = false;
    this.destroyed = false;
  }
  setTimeout() {
    return this;
  }
  setNoDelay() {
    return this;
  }
  setKeepAlive() {
    return this;
  }
  ref() {
    return this;
  }
  unref() {
    return this;
  }
  destroy() {
    this.destroyed = true;
    return this;
  }
  end() {
    return this;
  }
  getPeerCertificate() {
    return {};
  }
}

export class IncomingMessage extends Readable {
  constructor(socket) {
    super();
    this.socket = socket;
    this.httpVersion = "1.1";
    this.httpVersionMajor = 1;
    this.httpVersionMinor = 1;
    this.headers = {};
    this.headersDistinct = {};
    this.rawHeaders = [];
    this.trailers = {};
    this.rawTrailers = [];
    this.complete = false;
    this.statusCode = null;
    this.statusMessage = null;
    this.url = "";
    this.method = null;
    this.aborted = false;
  }
  get connection() {
    return this.socket;
  }
  setTimeout(_ms, cb) {
    if (cb) this.once("timeout", cb);
    return this;
  }
  _read() {}
}

// Node joins repeated headers with ", ", except set-cookie (an array) and a few that keep the first.
const FIRST_ONLY = new Set([
  "age",
  "authorization",
  "content-length",
  "content-type",
  "etag",
  "expires",
  "from",
  "host",
  "if-modified-since",
  "if-unmodified-since",
  "last-modified",
  "location",
  "max-forwards",
  "proxy-authorization",
  "referer",
  "retry-after",
  "server",
  "user-agent",
]);

function fillHeaders(res, pairs) {
  for (const [name, value] of pairs) {
    const key = name.toLowerCase();
    res.rawHeaders.push(name, value);
    res.headersDistinct[key] = [...(res.headersDistinct[key] ?? []), value];
    if (key === "set-cookie") res.headers[key] = [...(res.headers[key] ?? []), value];
    else if (!(key in res.headers)) res.headers[key] = value;
    else if (!FIRST_ONLY.has(key)) res.headers[key] += `, ${value}`;
  }
}

export class ClientRequest extends Writable {
  #chunks = [];
  #headers = new Map();
  #sent = false;
  #url;

  constructor(input, options, cb) {
    super();
    const opts = requestOptions(input, options, this.defaultProtocol);
    if (typeof cb === "function") this.once("response", cb);
    this.method = (opts.method ?? "GET").toUpperCase();
    this.protocol = opts.protocol;
    this.host = opts.hostname;
    this.path = opts.path ?? "/";
    this.agent = opts.agent;
    this.reusedSocket = false;
    this.aborted = false;
    this.finished = false;
    this.headersSent = false;
    this.maxHeadersCount = null;
    const hostHeader =
      opts.defaultPort === opts.port ? opts.hostname : `${opts.hostname}:${opts.port}`;
    const host =
      opts.hostname.includes(":") && !opts.hostname.startsWith("[")
        ? `[${hostHeader}]`
        : hostHeader;
    this.#url = `${opts.protocol}//${host}${this.path}`;
    if (opts.auth)
      this.setHeader("Authorization", `Basic ${Buffer.from(opts.auth).toString("base64")}`);
    const headers = opts.headers ?? {};
    if (Array.isArray(headers)) {
      for (let i = 0; i + 1 < headers.length; i += 2) this.appendHeader(headers[i], headers[i + 1]);
    } else {
      for (const [name, value] of Object.entries(headers)) {
        if (value !== undefined) this.setHeader(name, value);
      }
    }
    if (opts.timeout) this.setTimeout(opts.timeout);
    if (opts.signal) {
      const abort = () => this.destroy(abortError(opts.signal.reason));
      if (opts.signal.aborted) queueMicrotask(abort);
      else opts.signal.addEventListener("abort", abort, { once: true });
    }
    this.socket = new FakeSocket(opts.hostname);
    queueMicrotask(() => {
      if (!this.destroyed) this.emit("socket", this.socket);
    });
  }

  get connection() {
    return this.socket;
  }

  setHeader(name, value) {
    if (this.#sent)
      throw codeError(
        Error,
        "ERR_HTTP_HEADERS_SENT",
        "Cannot set headers after they are sent to the client",
      );
    this.#headers.set(String(name).toLowerCase(), [String(name), value]);
    return this;
  }
  appendHeader(name, value) {
    const key = String(name).toLowerCase();
    const existing = this.#headers.get(key);
    if (!existing) return this.setHeader(name, value);
    const values = [existing[1], value].flat();
    this.#headers.set(key, [existing[0], values]);
    return this;
  }
  getHeader(name) {
    return this.#headers.get(String(name).toLowerCase())?.[1];
  }
  getHeaders() {
    return Object.fromEntries([...this.#headers].map(([key, [, value]]) => [key, value]));
  }
  getHeaderNames() {
    return [...this.#headers.keys()];
  }
  getRawHeaderNames() {
    return [...this.#headers.values()].map(([name]) => name);
  }
  hasHeader(name) {
    return this.#headers.has(String(name).toLowerCase());
  }
  removeHeader(name) {
    this.#headers.delete(String(name).toLowerCase());
  }
  flushHeaders() {}
  setNoDelay() {}
  setSocketKeepAlive() {}
  // The host call has the run's time limit; a socket timeout can't fire before the reply.
  setTimeout(_ms, cb) {
    if (cb) this.once("timeout", cb);
    return this;
  }
  abort() {
    if (this.aborted) return;
    this.aborted = true;
    queueMicrotask(() => this.emit("abort"));
    this.destroy();
  }

  _write(chunk, encoding, done) {
    this.#chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, encoding));
    done();
  }

  _final(done) {
    this.#sent = true;
    this.headersSent = true;
    this.finished = true;
    // Answer on a later turn, as a socket would, so listeners added after end() still fire.
    setTimeout(() => {
      if (this.destroyed) return done();
      let reply;
      try {
        const headers = [];
        for (const [name, value] of this.#headers.values()) {
          for (const v of [value].flat()) headers.push([name, String(v)]);
        }
        reply = hostRequest({
          method: this.method,
          url: this.#url,
          headers,
          body: Buffer.concat(this.#chunks),
          follow: false,
        });
      } catch (e) {
        done();
        this.destroy(e);
        return;
      }
      done();
      const res = new IncomingMessage(this.socket);
      res.statusCode = reply.status;
      res.statusMessage = reply.statusText || STATUS_CODES[reply.status] || "";
      res.req = this;
      fillHeaders(res, reply.headers);
      this.res = res;
      const body = Buffer.from(reply.body.buffer, reply.body.byteOffset, reply.body.byteLength);
      if (body.length > 0 && this.method !== "HEAD") res.push(body);
      res.complete = true;
      res.push(null);
      if (this.listenerCount("response") === 0) res.resume();
      this.emit("response", res);
      this.emit("close");
    }, 0);
  }
}

function abortError(reason) {
  const err = codeError(Error, "ABORT_ERR", "The operation was aborted");
  err.name = "AbortError";
  if (reason !== undefined) err.cause = reason;
  return err;
}

// request(url[, options][, cb]) or request(options[, cb]), as Node accepts them.
function requestOptions(input, options, defaultProtocol) {
  let opts = {};
  if (typeof input === "string" || input instanceof URL || input?.href) {
    const u = new URL(String(input.href ?? input));
    opts = {
      protocol: u.protocol,
      hostname: u.hostname.replace(/^\[|\]$/g, ""),
      port: u.port,
      path: `${u.pathname}${u.search}`,
      auth: u.username
        ? `${decodeURIComponent(u.username)}:${decodeURIComponent(u.password)}`
        : undefined,
    };
    if (options && typeof options === "object") opts = { ...opts, ...options };
  } else if (input && typeof input === "object") {
    opts = { ...input };
  }
  const protocol = opts.protocol ?? opts.agent?.protocol ?? defaultProtocol;
  if (protocol !== "http:" && protocol !== "https:") {
    throw codeError(
      TypeError,
      "ERR_INVALID_PROTOCOL",
      `Protocol "${protocol}" not supported. Expected "${defaultProtocol}"`,
    );
  }
  const defaultPort = protocol === "https:" ? 443 : 80;
  const hostname = opts.hostname ?? (opts.host ?? "localhost").replace(/:\d+$/, "");
  const port = Number(opts.port || opts.defaultPort || defaultPort);
  return { ...opts, protocol, hostname, port, defaultPort };
}

function client(defaultProtocol) {
  class Request extends ClientRequest {
    get defaultProtocol() {
      return defaultProtocol;
    }
  }
  // `defaultProtocol` is read in the base constructor, before a subclass field would exist.
  Object.defineProperty(Request.prototype, "defaultProtocol", { value: defaultProtocol });
  const request = (input, options, cb) => {
    if (typeof options === "function") return new Request(input, undefined, options);
    return new Request(input, options, cb);
  };
  const get = (input, options, cb) => {
    const req = request(input, options, cb);
    req.end();
    return req;
  };
  const globalAgent = new Agent({
    protocol: defaultProtocol,
    defaultPort: defaultProtocol === "https:" ? 443 : 80,
  });
  const servers = stub("http", {
    functions: ["createServer"],
    classes: ["Server", "ServerResponse"],
  });
  return {
    ...servers,
    Agent,
    ClientRequest: Request,
    IncomingMessage,
    OutgoingMessage: Writable,
    STATUS_CODES,
    METHODS,
    globalAgent,
    maxHeaderSize: 16384,
    request,
    get,
    validateHeaderName(name) {
      if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(String(name))) {
        throw codeError(
          TypeError,
          "ERR_INVALID_HTTP_TOKEN",
          `Header name must be a valid HTTP token ["${name}"]`,
        );
      }
    },
    validateHeaderValue(name, value) {
      if (value === undefined) {
        throw codeError(
          TypeError,
          "ERR_HTTP_INVALID_HEADER_VALUE",
          `Invalid value "${value}" for header "${name}"`,
        );
      }
    },
    setMaxIdleHTTPParsers() {},
  };
}

export const http = () => client("http:");
export const https = () => client("https:");
