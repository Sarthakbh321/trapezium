import { createRequire } from "node:module";

/** The functions exported by the Rust addon (`bindings/node/src/lib.rs`). JSON in, JSON out. */
export interface NativeBinding {
  version(): string;
  resolveConfig(optionsJson: string): string;
}

const require = createRequire(import.meta.url);

/**
 * The napi-generated loader picks the `.node` file for this platform. `src/` and `dist/` are both
 * one level below the package root, so the relative path works from either.
 */
export const native = require("../native/native.cjs") as NativeBinding;
