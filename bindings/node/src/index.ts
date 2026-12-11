/**
 * trapezium: an embeddable sandbox for AI agents. No containers, VMs or services.
 *
 * Pre-release: files, Python, JavaScript/TypeScript and package installs work; the shell, guest
 * network access and snapshots are still to come (see the roadmap in the developer docs).
 */

import { native } from "./native.ts";

export { ConfigError, type ConfigErrorCode, resolveConfig } from "./config.ts";
export type * from "./generated/config.ts";
export {
  type CreateOptions,
  type DirEntry,
  type FileInfo,
  type HttpRequest,
  type HttpResponse,
  type InstalledPackage,
  type Language,
  type Lockdown,
  type NetworkHandler,
  type RunResult,
  Sandbox,
  SandboxError,
  SandboxFs,
} from "./sandbox.ts";

/** The library version. */
export const version: string = native.version();
