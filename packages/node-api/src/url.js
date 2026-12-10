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

const url = {
  ...legacy,
  fileURLToPath,
  pathToFileURL,
  domainToASCII: (domain) => String(domain).toLowerCase(),
  domainToUnicode: (domain) => String(domain),
};
// WHATWG URL, where the engine provides it.
if (typeof URL === "function") url.URL = URL;
if (typeof URLSearchParams === "function") url.URLSearchParams = URLSearchParams;

export default url;
