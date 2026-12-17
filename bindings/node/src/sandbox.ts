/// <reference lib="esnext.disposable" preserve="true" />
// (above: `AsyncDisposable`, for projects whose own `lib` is older.)
import { ConfigError, type ConfigErrorCode } from "./config.ts";
import type { Config, SandboxErrorCode, SandboxOptions } from "./generated/config.ts";
import { type HandlerCall, type NativeSandbox, native, packageDir } from "./native.ts";

/** A failed sandbox operation. `code` is stable; `message` is for people. */
export class SandboxError extends Error {
  override readonly name = "SandboxError";
  readonly code: SandboxErrorCode;
  /** The sandbox path or configuration key it's about. Empty when it isn't about one. */
  readonly path: string;

  constructor(code: SandboxErrorCode, path: string, message: string) {
    super(message);
    this.code = code;
    this.path = path;
  }
}

/** The outcome of running code. Errors in the code are a nonzero `exitCode` with `stderr`. */
export interface RunResult {
  stdout: string;
  stderr: string;
  exitCode: number;
  durationMs: number;
}

/** A guest language. */
export type Language = "python" | "javascript" | "typescript";

/** What {@link SandboxFs.stat} reports. */
export interface FileInfo {
  kind: "file" | "directory";
  /** Bytes; 0 for directories. */
  size: number;
  /** Last modification, in milliseconds since the Unix epoch. */
  modifiedMs: number;
}

/** One entry of {@link SandboxFs.list}. */
export interface DirEntry {
  name: string;
  kind: "file" | "directory";
  size: number;
}

/** A package {@link Sandbox.install} wrote. */
export interface InstalledPackage {
  ecosystem: "npm" | "pypi" | "pyodide";
  name: string;
  version: string;
}

/** The OS lockdown applied to the sandbox's worker process. */
export interface Lockdown {
  /** `linux`, `macos`, `windows`, ... */
  platform: string;
  /** No new privileges (Linux `PR_SET_NO_NEW_PRIVS`). */
  no_new_privs: boolean;
  /** The syscall allowlist is installed (seccomp-bpf on Linux, part of the Seatbelt profile on macOS). */
  syscall_filter: boolean;
  /** The deny-all Seatbelt profile is applied (macOS). */
  seatbelt: boolean;
  /** Landlock (Linux): `full`, `partial`, `unsupported`, or `off` elsewhere. */
  landlock: string;
  /** Resource limits are applied. */
  rlimits: boolean;
  /** The worker exits when its parent dies. */
  parent_death: boolean;
  /** Why the worker couldn't lock itself down, when the platform says. */
  problem: string | null;
}

/** A guest's HTTP request, as a {@link NetworkHandler} gets it. */
export interface HttpRequest {
  method: string;
  /** The absolute URL, query included. */
  url: string;
  headers: [string, string][];
  body: Uint8Array;
}

/** What a {@link NetworkHandler} answers. A string body is sent as UTF-8. */
export interface HttpResponse {
  /** Defaults to 200. */
  status?: number;
  statusText?: string;
  headers?: [string, string][];
  body?: Uint8Array | string;
}

/**
 * Answers guest requests in place of the network: mocks and recorded responses, your own proxy,
 * or injecting credentials. It gets only requests the network policy permits (`network.mode` and
 * `network.allow` still apply), each redirect hop on its own. A thrown error (or rejection) is the
 * failure the guest sees. An answer that doesn't come before the run's time limit fails the
 * request. While it runs, calls into the same sandbox fail with `busy`: a handler can't call back
 * into its own sandbox.
 */
export type NetworkHandler = (request: HttpRequest) => HttpResponse | Promise<HttpResponse>;

/** Options for {@link Sandbox.create}: the configuration, and an optional network handler. */
export type CreateOptions = SandboxOptions & { networkHandler?: NetworkHandler };

function nativeHandler(handle: NativeSandbox, handler: NetworkHandler) {
  return (call: HandlerCall): void => {
    const answer = async (): Promise<void> => {
      const head = JSON.parse(call.request) as Omit<HttpRequest, "body">;
      const response = await handler({ ...head, body: call.body });
      const body =
        typeof response.body === "string"
          ? new TextEncoder().encode(response.body)
          : (response.body ?? new Uint8Array(0));
      const meta = {
        status: response.status ?? 200,
        status_text: response.statusText ?? "",
        headers: response.headers ?? [],
      };
      handle.respond(call.id, JSON.stringify(meta), body, null);
    };
    answer().catch((e: unknown) => {
      handle.respond(call.id, null, null, `the network handler threw ${describe(e)}`);
    });
  };
}

/** What a handler threw, as text, whatever it is: describing it must not throw too. */
function describe(e: unknown): string {
  try {
    return e instanceof Error ? `${e.name}: ${e.message}` : String(e);
  } catch {
    return "a value that can't be shown";
  }
}

type ErrorBody = { kind: "config" | "sandbox"; code: string; path: string; message: string };
type Envelope<T> = { ok: T } | { error: ErrorBody };

export function unwrap<T>(json: string): T {
  const result = JSON.parse(json) as Envelope<T>;
  if ("error" in result) {
    const { kind, code, path, message } = result.error;
    if (kind === "config") throw new ConfigError(code as ConfigErrorCode, path, message);
    throw new SandboxError(code as SandboxErrorCode, path, message);
  }
  return result.ok;
}

type Call = (
  op: string,
  args?: object,
  data?: Uint8Array,
) => Promise<{ ok: unknown; data: Uint8Array }>;

/**
 * A sandbox: a virtual filesystem, and Python and JavaScript/TypeScript that can only see it.
 *
 * ```ts
 * await using sb = await Sandbox.create();
 * await sb.fs.write("data.csv", "a,b\n1,2\n");
 * const result = await sb.runPython("print(open('data.csv').read())");
 * ```
 */
/** The native sandbox behind each {@link Sandbox}, for the tools ({@link Tools}). Not exported. */
const natives = new WeakMap<Sandbox, NativeSandbox>();

/** The native sandbox behind `sandbox`. Internal to the package. */
export function nativeOf(sandbox: Sandbox): NativeSandbox {
  const handle = natives.get(sandbox);
  if (!handle) throw new TypeError("not a Sandbox");
  return handle;
}

export class Sandbox implements AsyncDisposable {
  /** Files in and out. Relative paths are relative to the working directory (`/workspace`). */
  readonly fs: SandboxFs;
  readonly #call: Call;

  private constructor(call: Call) {
    this.#call = call;
    this.fs = new SandboxFs(call);
  }

  /**
   * Start a sandbox. Options are merged over the defaults (and `preset`); invalid options throw
   * {@link ConfigError}, ones this host can't honour throw {@link SandboxError}. `networkHandler`
   * answers the guest's HTTP requests in place of the network (see {@link NetworkHandler}); the
   * network policy still decides which requests reach it.
   */
  static async create(options: CreateOptions = {}): Promise<Sandbox> {
    const { networkHandler, ...config } = options;
    const handle = new native.NativeSandbox();
    const handler = networkHandler ? nativeHandler(handle, networkHandler) : null;
    unwrap<null>(await handle.open(JSON.stringify(config), packageDir, handler));
    const sandbox = new Sandbox(async (op, args = {}, data) => {
      const out = await handle.call(op, JSON.stringify(args), data ?? null);
      return { ok: unwrap(out.json), data: out.data };
    });
    natives.set(sandbox, handle);
    return sandbox;
  }

  /** Run code in `language` and wait for it, and everything it scheduled, to finish. */
  async run(language: Language, code: string): Promise<RunResult> {
    const { ok } = await this.#call("run", { language, code });
    const r = ok as { stdout: string; stderr: string; exit_code: number; duration_ms: number };
    return { stdout: r.stdout, stderr: r.stderr, exitCode: r.exit_code, durationMs: r.duration_ms };
  }

  /**
   * Run a bash script in the working directory (`grep`, `sed`, `awk`, `jq`, pipes...). Runs in the
   * sandbox, over its files. The working directory, variables and functions carry over to the next
   * call; `python` runs in the sandbox's Python and `pip install` / `npm install` work like
   * `install`.
   */
  async shell(script: string): Promise<RunResult> {
    const { ok } = await this.#call("shell", { script });
    const r = ok as { stdout: string; stderr: string; exit_code: number; duration_ms: number };
    return { stdout: r.stdout, stderr: r.stderr, exitCode: r.exit_code, durationMs: r.duration_ms };
  }

  /** Run Python. Names persist between runs, like a notebook; top-level `await` works. */
  runPython(code: string): Promise<RunResult> {
    return this.run("python", code);
  }

  /** Run JavaScript as an ES module in the working directory (imports and top-level `await` work). */
  runJs(code: string): Promise<RunResult> {
    return this.run("javascript", code);
  }

  /** Run TypeScript (types are stripped, not checked) as an ES module in the working directory. */
  runTs(code: string): Promise<RunResult> {
    return this.run("typescript", code);
  }

  /**
   * Install packages with their dependencies: npm packages into `/workspace/node_modules`, Python
   * packages from Pyodide's own builds (numpy, pandas, ...) or, for pure-Python ones, PyPI. Runs on
   * the host and checks every file's hash; install scripts never run. Packages already installed in
   * a version that satisfies the request are left alone and not returned.
   */
  async install(packages: { npm?: string[]; pypi?: string[] }): Promise<InstalledPackage[]> {
    const { ok } = await this.#call("install", packages);
    return ok as InstalledPackage[];
  }

  /** The resolved configuration and the OS lockdown in effect. */
  async info(): Promise<{ config: Config; lockdown: Lockdown }> {
    const { ok } = await this.#call("info");
    return ok as { config: Config; lockdown: Lockdown };
  }

  /** Stop the sandbox. Later calls throw a `closed` {@link SandboxError}. Closing twice is fine. */
  async close(): Promise<void> {
    await this.#call("close");
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }
}

/** The sandbox filesystem, from the host. Quotas apply; guest policy doesn't. */
export class SandboxFs {
  readonly #call: Call;

  /** @internal */
  constructor(call: Call) {
    this.#call = call;
  }

  /** The bytes of a file. */
  async read(path: string): Promise<Uint8Array> {
    return (await this.#call("fs.read", { path })).data;
  }

  /** A file's contents as UTF-8 text. */
  async readText(path: string): Promise<string> {
    return new TextDecoder().decode(await this.read(path));
  }

  /** Write a file (text as UTF-8), replacing it and creating missing parent directories. */
  async write(path: string, data: string | Uint8Array): Promise<void> {
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
    await this.#call("fs.write", { path }, bytes);
  }

  /** A directory's entries, sorted by name. */
  async list(path = "."): Promise<DirEntry[]> {
    return (await this.#call("fs.list", { path })).ok as DirEntry[];
  }

  /** What is at `path`. Throws a `not_found` {@link SandboxError} if nothing is. */
  async stat(path: string): Promise<FileInfo> {
    const s = (await this.#call("fs.stat", { path })).ok as {
      kind: FileInfo["kind"];
      size: number;
      modified_ms: number;
    };
    return { kind: s.kind, size: s.size, modifiedMs: s.modified_ms };
  }

  /** Whether anything is at `path`. */
  async exists(path: string): Promise<boolean> {
    return (await this.#call("fs.exists", { path })).ok as boolean;
  }

  /** Create a directory and any missing parents. An existing directory is fine. */
  async mkdir(path: string): Promise<void> {
    await this.#call("fs.mkdir", { path });
  }

  /** Remove a file or an empty directory; with `recursive`, a directory and everything in it. */
  async remove(path: string, options: { recursive?: boolean } = {}): Promise<void> {
    await this.#call("fs.remove", { path, recursive: options.recursive ?? false });
  }

  /** Move a file or directory, replacing a file at `to`. */
  async rename(from: string, to: string): Promise<void> {
    await this.#call("fs.rename", { from, to });
  }
}
