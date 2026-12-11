// `require`, CommonJS loading and the `module` built-in. Resolution and loading are host calls
// (Node's algorithm on the host, over the VFS); TypeScript arrives type-stripped.
import path from "node:path";
import { core, hostError, nativeAddon, ops } from "./internal.js";
import { builtin, builtinNames, isBuiltin } from "./registry.js";
import { fileURLToPath } from "./url.js";

const { op_trz_resolve, op_trz_load } = ops;
const cache = Object.create(null);
// The entry point of a `node` command (`require.main`): the module for `mainFile`.
let mainFile;
let mainModule;
const CJS_PARAMS = ["exports", "require", "module", "__filename", "__dirname"];

export function makeRequire(fromPath) {
  const resolve = (specifier) => {
    try {
      return op_trz_resolve(String(specifier), fromPath, "require");
    } catch (e) {
      const err = hostError(e);
      if (err.code === "ERR_MODULE_NOT_FOUND") err.code = "MODULE_NOT_FOUND";
      throw err;
    }
  };
  const require = (specifier) => {
    const resolved = resolve(specifier);
    if (resolved.startsWith("node:")) return builtin(resolved.slice(5));
    if (resolved.endsWith(".node")) throw nativeAddon(resolved);
    return requireCjs(resolved);
  };
  require.resolve = (specifier) => {
    const resolved = resolve(specifier);
    return resolved.startsWith("node:") ? resolved.slice(5) : resolved;
  };
  require.resolve.paths = () => [];
  require.cache = cache;
  Object.defineProperty(require, "main", { enumerable: true, get: () => mainModule });
  return require;
}

// Load (once) and run a module as CommonJS. ES modules can't be `require`d synchronously here.
export function requireCjs(file) {
  const cached = cache[file];
  if (cached) return cached.exports;
  let loaded;
  try {
    loaded = op_trz_load(file);
  } catch (e) {
    throw hostError(e, "open", file);
  }
  if (loaded.format === "esm") {
    const err = new Error(`require() of ES module ${file} is not supported; use import`);
    err.code = "ERR_REQUIRE_ESM";
    throw err;
  }
  const module = new Module(file);
  cache[file] = module;
  if (file === mainFile && !mainModule) {
    module.id = ".";
    mainModule = module;
  }
  try {
    if (loaded.format === "json") {
      module.exports = JSON.parse(loaded.source);
    } else {
      const [fn, error] = core.compileFunction(
        withoutHashbang(loaded.source),
        `file://${file}`,
        undefined,
        CJS_PARAMS,
      );
      if (error) throw error.thrown;
      module.require = makeRequire(file);
      fn.call(module.exports, module.exports, module.require, module, file, path.dirname(file));
    }
  } catch (e) {
    delete cache[file];
    throw e;
  }
  module.loaded = true;
  return module.exports;
}

// A `#!` line (a command's first line) isn't JavaScript inside a function: blank it, keeping
// line numbers.
function withoutHashbang(source) {
  return source.startsWith("#!") ? `//${source.slice(2)}` : source;
}

// The file a `node` command runs: `require.main` is its module.
export function setMain(file) {
  mainFile = file;
  mainModule = undefined;
}

// `node -e` / `node -p`: run `code` as CommonJS in `[eval]` at `dir`; the value of its last
// expression statement is the result (printed for -p).
export function evalCommonJs(code, dir) {
  const file = path.join(dir, "[eval]");
  const module = new Module(file);
  module.id = "[eval]";
  module.require = makeRequire(file);
  mainModule = module;
  const scope = {
    exports: module.exports,
    require: module.require,
    module,
    __filename: "[eval]",
    __dirname: ".",
  };
  // An indirect eval with the CommonJS names in scope gives the completion value, as Node does.
  const names = Object.keys(scope);
  // biome-ignore lint/security/noGlobalEval: `node -e` runs code from a string, as Node does.
  const run = globalThis.eval(
    `(function (${names.join(", ")}) { return eval(arguments[${names.length}]); })`,
  );
  return run(...names.map((n) => scope[n]), code);
}

class Module {
  constructor(id = "", parent = undefined) {
    this.id = id;
    this.filename = id;
    this.path = path.dirname(id);
    this.exports = {};
    this.parent = parent;
    this.loaded = false;
    this.children = [];
    this.paths = [];
  }
}

// `createRequire(import.meta.url)` or `createRequire("/abs/file.js")`.
function createRequire(from) {
  const s = typeof from === "string" ? from : String(from?.href ?? from);
  const file = s.startsWith("file:") ? fileURLToPath(s) : s;
  if (!file.startsWith("/")) {
    const err = new TypeError(
      `The argument 'filename' must be a file URL object, file URL string, or absolute path string. Received '${s}'`,
    );
    err.code = "ERR_INVALID_ARG_VALUE";
    throw err;
  }
  return makeRequire(file);
}

Object.assign(Module, {
  Module,
  createRequire,
  isBuiltin,
  _cache: cache,
  _extensions: Object.create(null),
  globalPaths: [],
  syncBuiltinESMExports: () => {},
  register: () => {},
  findSourceMap: () => undefined,
});
Object.defineProperty(Module, "builtinModules", {
  enumerable: true,
  get: () => builtinNames(),
});

export default Module;
