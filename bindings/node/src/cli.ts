#!/usr/bin/env node
// The `trapezium` command (`trapezium mcp`). The work is done in the native addon, shared with the
// Python package's `trapezium` script, so the two can't differ.

import { native, packageDir } from "./native.ts";

process.exitCode = native.cliMain(process.argv.slice(2), packageDir);
