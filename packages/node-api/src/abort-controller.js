// What vendored code imports as `abort-controller` (readable-stream): the engine's own
// AbortController and AbortSignal (deno_web's), so signals work across fetch, streams and events.
export const { AbortController, AbortSignal } = globalThis;
export default AbortController;
