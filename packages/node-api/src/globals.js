// Free variables vendored code expects (Node's globals), injected by build.mjs at bundle time so
// they resolve whether or not `install()` has run yet.
export { Buffer } from "node:buffer";
export { default as process } from "./process.js";
export { clearImmediate, setImmediate } from "./timers.js";
