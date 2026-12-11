// Stands in for deno_telemetry's telemetry.ts and util.ts, which deno_fetch loads for OpenTelemetry
// tracing. Tracing is off: nothing is recorded or sent.
(() => {
  const { internals } = __bootstrap;
  const DID_NOT_ENTER = Symbol("DID_NOT_ENTER");
  internals.__telemetry ??= {
    TRACING_ENABLED: false,
    PROPAGATORS: [],
    DID_NOT_ENTER,
    builtinTracer() {
      throw new Error("tracing is off");
    },
    ContextManager: { active: () => undefined },
    enterSpan: () => DID_NOT_ENTER,
    exitSpan() {},
  };
  internals.__telemetryUtil ??= {
    updateSpanFromClientResponse() {},
    updateSpanFromError() {},
    updateSpanFromRequest() {},
  };
  return {};
})();
