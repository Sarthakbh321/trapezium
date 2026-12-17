import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { locate } from "./platform.ts";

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
  toolSpecs(hostJson: string): Promise<string>;
  callTool(name: string, argsJson: string, hostJson: string): Promise<string>;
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
  cliMain(args: string[], packageDir?: string | null): number;
  NativeSandbox: new () => NativeSandbox;
}

const require = createRequire(import.meta.url);
const found = locate({
  platform: process.platform,
  arch: process.arch,
  // `src/` and `dist/` are both one level below the package root.
  root: fileURLToPath(new URL("..", import.meta.url)),
  resolve: (id) => require.resolve(id),
});

export const native = require(found.addon) as NativeBinding;

/** Where the runtime (`runtime/trapezium-worker`, `runtime/pyodide/`) lives. */
export const packageDir: string = found.packageDir;
