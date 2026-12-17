/**
 * trapezium: a sandbox for AI agents that runs inside your app. No containers, VMs or services.
 *
 * Start with {@link Sandbox.create}. Early release: the API can still change.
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
export {
  type ToolAnnotations,
  type ToolContent,
  type ToolResult,
  type ToolSpec,
  Tools,
  type ToolsOptions,
} from "./tools.ts";

/** The library version. */
export const version: string = native.version();
