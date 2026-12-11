// `url`: the legacy API (vendored `url`), plus the file-URL helpers.

import path from "node:path";
import legacy from "url-legacy";

export function fileURLToPath(url) {
  const s = typeof url === "string" ? url : String(url?.href ?? url);
  if (!s.startsWith("file://")) {
    const err = new TypeError("The URL must be of scheme file");
    err.code = "ERR_INVALID_URL_SCHEME";
    throw err;
  }
  return decodeURIComponent(s.slice("file://".length).replace(/^[^/]*/, ""));
}

export function pathToFileURL(p) {
  const href = `file://${encodeURI(path.resolve(p)).replace(/[?#]/g, encodeURIComponent)}`;
  return typeof URL === "function" ? new URL(href) : { href, toString: () => href };
}

// The options `http.request` takes, from a WHATWG URL (Node's own conversion).
export function urlToHttpOptions(u) {
  const { hostname, pathname, port, username, password, search } = u;
  const options = {
    __proto__: null,
    ...u,
    protocol: u.protocol,
    hostname: hostname?.startsWith("[") ? hostname.slice(1, -1) : hostname,
    hash: u.hash,
    search,
    pathname,
    path: `${pathname || ""}${search || ""}`,
    href: u.href,
  };
  if (port !== "") options.port = Number(port);
  if (username || password) {
    options.auth = `${decodeURIComponent(username)}:${decodeURIComponent(password)}`;
  }
  return options;
}

const url = {
  ...legacy,
  fileURLToPath,
  pathToFileURL,
  urlToHttpOptions,
  domainToASCII: (domain) => String(domain).toLowerCase(),
  domainToUnicode: (domain) => String(domain),
};
// WHATWG URL, where the engine provides it.
if (typeof URL === "function") url.URL = URL;
if (typeof URLSearchParams === "function") url.URLSearchParams = URLSearchParams;

export default url;
