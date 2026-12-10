// The built-in modules by name. Each is created on first use (index.js registers them).
const factories = new Map();
const loaded = new Map();

export function register(name, factory) {
  factories.set(name, factory);
}

export function builtinNames() {
  return [...factories.keys()];
}

export function isBuiltin(name) {
  return factories.has(String(name).replace(/^node:/, ""));
}

export function builtin(name) {
  let mod = loaded.get(name);
  if (mod === undefined) {
    const factory = factories.get(name);
    if (!factory) {
      const err = new Error(`Cannot find module 'node:${name}'`);
      err.code = "MODULE_NOT_FOUND";
      throw err;
    }
    mod = factory();
    loaded.set(name, mod);
  }
  return mod;
}
