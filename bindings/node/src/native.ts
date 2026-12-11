import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

/** The result of {@link NativeSandbox.call}: a JSON envelope, and file bytes for `fs.read`. */
export interface CallResult {
  json: string;
  data: Uint8Array;
}

/** A guest request for the network handler, answered with {@link NativeSandbox.respond}. */
export interface HandlerCall {
  id: number;
  /** `{"method", "url", "headers": [[name, value], ...]}` */
  request: string;
  body: Uint8Array;
}

/** A sandbox slot in the Rust addon. Every method resolves to a JSON envelope. */
export interface NativeSandbox {
  open(
    optionsJson: string,
    packageDir?: string | null,
    handler?: ((call: HandlerCall) => void) | null,
  ): Promise<string>;
  call(op: string, argsJson: string, data?: Uint8Array | null): Promise<CallResult>;
  respond(
    id: number,
    responseJson?: string | null,
    body?: Uint8Array | null,
    error?: string | null,
  ): void;
}

/** The functions exported by the Rust addon (`bindings/node/src/lib.rs`). JSON in, JSON out. */
export interface NativeBinding {
  version(): string;
  resolveConfig(optionsJson: string): string;
  NativeSandbox: new () => NativeSandbox;
}

const require = createRequire(import.meta.url);

/**
 * The napi-generated loader picks the `.node` file for this platform. `src/` and `dist/` are both
 * one level below the package root, so the relative path works from either.
 */
export const native = require("../native/native.cjs") as NativeBinding;

/** The package root, where the runtime (`runtime/trapezium-worker`, `runtime/pyodide/`) lives. */
export const packageDir: string = fileURLToPath(new URL("..", import.meta.url));
