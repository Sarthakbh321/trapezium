// `timers` and `timers/promises`, over the engine's timers.
export function setImmediate(fn, ...args) {
  return setTimeout(fn, 0, ...args);
}

export function clearImmediate(timer) {
  clearTimeout(timer);
}

function abortError(signal) {
  const err = new Error("The operation was aborted", { cause: signal?.reason });
  err.name = "AbortError";
  err.code = "ABORT_ERR";
  return err;
}

function delayed(schedule, value, signal) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(abortError(signal));
      return;
    }
    const timer = schedule(() => resolve(value));
    signal?.addEventListener?.("abort", () => {
      clearTimeout(timer);
      reject(abortError(signal));
    });
  });
}

export const promises = {
  setTimeout: (delay, value, options = {}) =>
    delayed((done) => setTimeout(done, delay), value, options.signal),
  setImmediate: (value, options = {}) =>
    delayed((done) => setTimeout(done, 0), value, options.signal),
  async *setInterval(delay, value, options = {}) {
    for (;;) yield await promises.setTimeout(delay, value, options);
  },
  scheduler: {
    wait: (delay, options) => promises.setTimeout(delay, undefined, options),
    yield: () => promises.setImmediate(),
  },
};

export default {
  setTimeout: (...args) => setTimeout(...args),
  clearTimeout: (t) => clearTimeout(t),
  setInterval: (...args) => setInterval(...args),
  clearInterval: (t) => clearInterval(t),
  setImmediate,
  clearImmediate,
  promises,
};
