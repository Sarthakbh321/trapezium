/**
 * trapezium: an embeddable sandbox for AI agents. No containers, VMs or services.
 *
 * Pre-release: only configuration resolution is implemented so far. `Sandbox` arrives with the
 * engine (see the roadmap in the developer docs).
 */

import { native } from "./native.ts";

export { ConfigError, type ConfigErrorCode, resolveConfig } from "./config.ts";
export type * from "./generated/config.ts";

/** The library version. */
export const version: string = native.version();
