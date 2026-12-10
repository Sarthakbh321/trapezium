// trapezium guest bootstrap: web globals (web.js), then the Node API layer and the engine's
// internal entry points. Every capability is one of our ops. Nothing reaches the host OS directly.
import "ext:trapezium/web.js";
import {
  builtin,
  evalCommonJs,
  exitCode,
  hasExited,
  install as installNode,
  format as nodeFormat,
  requireCjs,
  setMain,
  startProcess,
} from "ext:trapezium/node-api.js";
import {
  bootPyodide,
  loadPackages,
  mountVfs,
  runPython,
  runPythonCommand,
  startPython,
} from "ext:trapezium/pyodide.js";

installNode();

// `console` formats like Node's (util.format, objects through util.inspect).
const { op_trz_write } = globalThis.Deno.core.ops;
for (const [method, fd] of [
  ["log", 1],
  ["info", 1],
  ["debug", 1],
  ["warn", 2],
  ["error", 2],
  ["trace", 2],
]) {
  globalThis.console[method] = (...args) => op_trz_write(fd, `${nodeFormat(...args)}\n`);
}

// The engine's internal entry points, for the host's scripts (never part of a guest's API).
Object.defineProperty(globalThis, Symbol.for("trapezium.internal"), {
  value: Object.freeze({
    builtin,
    requireCjs,
    startProcess,
    setMain,
    evalCommonJs,
    exitCode,
    hasExited,
    bootPyodide,
    mountVfs,
    startPython,
    runPython,
    runPythonCommand,
    loadPackages,
  }),
});

// Guests must not see deno_core's internals (and Pyodide would otherwise detect "Deno").
delete globalThis.Deno;
delete globalThis.__bootstrap;
