import { nativeOf, type Sandbox, unwrap } from "./sandbox.ts";

/** Hints about a tool's effects, for deciding what to ask the user to approve. */
export interface ToolAnnotations {
  read_only: boolean;
  destructive: boolean;
  idempotent: boolean;
  /** The tool may reach outside the sandbox (the network, the host's files). */
  open_world: boolean;
}

/** One tool, as an agent framework or MCP client sees it. */
export interface ToolSpec {
  name: string;
  title: string;
  /** What the tool does and when to use it, written for the model. */
  description: string;
  /** JSON Schema of the arguments (an object, with no `$ref`). */
  input_schema: Record<string, unknown>;
  /** JSON Schema of {@link ToolResult.structured} for a successful call. */
  output_schema: Record<string, unknown>;
  annotations: ToolAnnotations;
}

/** One piece of a tool result. `data` is base64. */
export type ToolContent =
  | { type: "text"; text: string }
  | { type: "image"; mime_type: string; data: string }
  | { type: "file"; path: string; mime_type: string; data: string }
  | { type: "link"; path: string; mime_type: string; size: number };

/** The result of {@link Tools.call}. */
export interface ToolResult {
  /** What the model reads, in order. */
  content: ToolContent[];
  /** The same result as JSON, matching the tool's output schema. `null` when `isError`. */
  structured: Record<string, unknown> | null;
  /** The tool ran but failed (a missing file, a timeout, a refused path, bad arguments). */
  isError: boolean;
  /** The text parts, joined with newlines. */
  text: string;
}

/** Host folders the tools may use. Without them the tools can't touch the host's disk. */
export interface ToolsOptions {
  /** Adds `import_file`, which copies files from these host folders into the sandbox. */
  allowRead?: string[];
  /** Adds `save_file`, which copies files from the sandbox into this folder. */
  output?: string;
}

/**
 * The agent tools for a sandbox: what an agent framework hands a model. The same tools,
 * descriptions and results as the MCP server (`trapezium mcp`); framework adapters wrap them.
 *
 * ```ts
 * const tools = new Tools(sb);
 * for (const spec of await tools.specs()) console.log(spec.name);
 * console.log((await tools.call("shell", { command: "ls" })).text);
 * ```
 */
export class Tools {
  readonly #sandbox: Sandbox;
  readonly #host: string;

  constructor(sandbox: Sandbox, options: ToolsOptions = {}) {
    this.#sandbox = sandbox;
    this.#host = JSON.stringify({
      allow_read: options.allowRead ?? [],
      output: options.output ?? null,
    });
  }

  /** The tools, in the order agents see them. Throws {@link ConfigError} for a missing folder. */
  async specs(): Promise<ToolSpec[]> {
    return unwrap<ToolSpec[]>(await nativeOf(this.#sandbox).toolSpecs(this.#host));
  }

  /**
   * Call the tool `name`. A tool that fails resolves to a result with `isError`, for the model
   * to read; an unknown tool throws {@link SandboxError} (`invalid_request`).
   */
  async call(name: string, args: Record<string, unknown> = {}): Promise<ToolResult> {
    const json = await nativeOf(this.#sandbox).callTool(name, JSON.stringify(args), this.#host);
    const out = unwrap<{
      content: ToolContent[];
      structured: Record<string, unknown> | null;
      is_error: boolean;
    }>(json);
    const text = out.content.flatMap((c) => (c.type === "text" ? [c.text] : [])).join("\n");
    return { content: out.content, structured: out.structured, isError: out.is_error, text };
  }
}
