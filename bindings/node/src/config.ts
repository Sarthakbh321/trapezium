import type { Config, SandboxOptions } from "./generated/config.ts";
import { native } from "./native.ts";

/** Why a configuration was rejected. Matches the Python binding's codes exactly. */
export type ConfigErrorCode =
  | "invalid_json"
  | "unknown_key"
  | "invalid_type"
  | "invalid_value"
  | "conflict"
  | "unknown_preset";

/** A rejected configuration, pointing at the offending key. */
export class ConfigError extends Error {
  override readonly name = "ConfigError";
  readonly code: ConfigErrorCode;
  /** Dotted path to the key, e.g. `limits.timeout_s`. Empty for the root. */
  readonly path: string;
  /** The reason, without the path prefix. */
  readonly detail: string;

  constructor(code: ConfigErrorCode, path: string, detail: string) {
    super(`${path === "" ? "(root)" : path}: ${detail}`);
    this.code = code;
    this.path = path;
    this.detail = detail;
  }
}

type Envelope<T> = { ok: T } | { error: { code: ConfigErrorCode; path: string; message: string } };

/**
 * Resolve sandbox options into the effective configuration: defaults, then the preset, then your
 * options. Throws {@link ConfigError} for unknown keys, wrong types or conflicting settings.
 */
export function resolveConfig(options: SandboxOptions = {}): Config {
  const result = JSON.parse(native.resolveConfig(JSON.stringify(options))) as Envelope<Config>;
  if ("error" in result) {
    const { code, path, message } = result.error;
    throw new ConfigError(code, path, message);
  }
  return result.ok;
}
