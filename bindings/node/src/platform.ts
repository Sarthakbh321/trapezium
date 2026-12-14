import { existsSync } from "node:fs";
import { dirname, join } from "node:path";

/**
 * The platforms we publish a package for, as napi names them. Each package holds the addon, the
 * worker and Pyodide, and is an optional dependency of `trapezium-sandbox`: npm installs the one
 * that fits.
 */
export const PLATFORMS = ["darwin-arm64", "linux-arm64-gnu", "linux-x64-gnu"] as const;

/** The npm package for a platform. */
export const platformPackage = (platform: string): string => `@trapezium-sandbox/${platform}`;

/** The addon's file name, in a platform package and in a development checkout's `native/`. */
export const addonFile = (platform: string): string => `trapezium.${platform}.node`;

export interface Host {
  /** `process.platform` */
  platform: string;
  /** `process.arch` */
  arch: string;
  /** The root of this package. */
  root: string;
  /** Node's module resolution. Throws if there's no such module. */
  resolve: (id: string) => string;
}

/** Find the addon, and the directory with `runtime/`: this checkout's build, or the platform package. */
export function locate({ platform, arch, root, resolve }: Host): {
  addon: string;
  packageDir: string;
} {
  const name = `${platform}-${arch}${platform === "linux" ? "-gnu" : ""}`;
  if (!PLATFORMS.some((p) => p === name)) {
    throw new Error(
      `trapezium-sandbox doesn't support ${platform} on ${arch}. ` +
        "It runs on Linux with glibc (x64 and arm64) and on macOS on Apple silicon.",
    );
  }
  const built = join(root, "native", addonFile(name));
  if (existsSync(built)) return { addon: built, packageDir: root };

  let manifest: string;
  try {
    manifest = resolve(`${platformPackage(name)}/package.json`);
  } catch (cause) {
    throw new Error(
      `${platformPackage(name)} isn't installed. It's an optional dependency of trapezium-sandbox ` +
        "with the files for this system. Reinstall without `--omit=optional`; if the lockfile or " +
        "node_modules came from another system, delete both first." +
        (platform === "linux" ? " Alpine and other musl systems aren't supported." : ""),
      { cause },
    );
  }
  const packageDir = dirname(manifest);
  return { addon: join(packageDir, addonFile(name)), packageDir };
}
