// Shared helpers: the engine's ops, the working directory, Node-style errors.
// `globalThis.Deno` exists only while bootstrap.js runs; everything here captures what it needs then.

export const ops = globalThis.Deno?.core?.ops ?? {};
export const core = globalThis.Deno?.core;

export const CWD = "/workspace";

const MESSAGES = {
  ENOENT: "no such file or directory",
  ENOTDIR: "not a directory",
  EISDIR: "illegal operation on a directory",
  EINVAL: "invalid argument",
  EEXIST: "file already exists",
  ENOTEMPTY: "directory not empty",
  ENAMETOOLONG: "name too long",
  ENOSPC: "no space left on device",
  EBADF: "bad file descriptor",
  EPERM: "operation not permitted",
};

// Linux errno values, as Node reports them (negated).
const ERRNO = {
  EPERM: 1,
  ENOENT: 2,
  EBADF: 9,
  EEXIST: 17,
  ENOTDIR: 20,
  EISDIR: 21,
  EINVAL: 22,
  ENOSPC: 28,
  ENAMETOOLONG: 36,
  ENOTEMPTY: 39,
};

// Ops fail with "[CODE] message"; turn that into a Node-style error with `code`.
export function hostError(e, syscall, path) {
  const match = /^\[([A-Z_]+)\] ([\s\S]*)$/.exec(e?.message ?? "");
  if (!match) return e;
  const [, code, message] = match;
  if (!(code in MESSAGES)) {
    const err = new Error(message);
    err.code = code;
    return err;
  }
  const where = path === undefined ? syscall : `${syscall} '${path}'`;
  const err = new Error(`${code}: ${MESSAGES[code]}, ${where}`);
  err.code = code;
  err.errno = -ERRNO[code];
  err.syscall = syscall;
  if (path !== undefined) err.path = path;
  return err;
}

export function call(fn, syscall, path, ...args) {
  try {
    return fn(path, ...args);
  } catch (e) {
    throw hostError(e, syscall, path);
  }
}

export function codeError(Kind, code, message) {
  const err = new Kind(message);
  err.code = code;
  return err;
}

// What a sandboxed program gets for a capability the sandbox doesn't offer. A capability the
// sandbox denies by design carries its documented error code (`process_spawn_denied`...), named
// in the message too, so it shows on stderr; anything else is ERR_NOT_SUPPORTED.
// A native addon (a `.node` file) can't load: the sandbox runs JavaScript only.
export function nativeAddon(file) {
  return codeError(
    Error,
    "native_addon",
    `${file} is a native addon, which can't load in the sandbox (native_addon); use a package without native code`,
  );
}

export function unsupported(what, code) {
  if (code) return codeError(Error, code, `${what} is not available in the sandbox (${code})`);
  return codeError(Error, "ERR_NOT_SUPPORTED", `${what} is not available in the sandbox`);
}
