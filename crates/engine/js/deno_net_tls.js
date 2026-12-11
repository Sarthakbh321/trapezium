// Stands in for deno_net's 02_tls.js, which deno_fetch's createHttpClient loads. Custom HTTP
// clients (certificates, proxies) aren't offered: the host makes every request.
(() => ({
  loadTlsKeyPair() {
    throw new TypeError("custom HTTP clients aren't available in the sandbox");
  },
}))();
