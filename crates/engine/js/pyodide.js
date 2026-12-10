// Pyodide host glue: boot Pyodide as a d8-style shell, and mount VFS directories into its
// filesystem. Loaded by node.js before bootstrap.js hides `Deno`.
const { op_trz_fs_stat, op_trz_fs_read, op_trz_fs_readdir } = globalThis.Deno.core.ops;

// Boot Pyodide from the engine's assets. Pyodide and Emscripten pick their environment from the
// globals present while they load, so for the duration:
// - `process` (our Node layer) is hidden, or they would take the Node code paths;
// - a `WorkerGlobalScope` is shown, so Emscripten gets randomness from `crypto.getRandomValues`
//   instead of the shell-mode fallback (which runs `os.system`).
export async function bootPyodide({
  moduleURL = "asset:///assets/pyodide/pyodide.mjs",
  indexURL = "/assets/pyodide/",
  ...options
} = {}) {
  const process = globalThis.process;
  delete globalThis.process;
  globalThis.WorkerGlobalScope = class WorkerGlobalScope {};
  try {
    const { loadPyodide } = await import(moduleURL);
    return await loadPyodide({ indexURL, ...options });
  } finally {
    delete globalThis.WorkerGlobalScope;
    globalThis.process = process;
  }
}

// A read-only Emscripten filesystem whose files live in the VFS. `FS` and `ERRNO_CODES` come from
// the Emscripten module (`pyodide.FS`, `pyodide.ERRNO_CODES`).
function vfsEmscriptenFs(FS, ERRNO_CODES) {
  const errno = (e) => {
    const code = /^\[([A-Z_]+)\]/.exec(e?.message ?? "")?.[1];
    return new FS.ErrnoError(ERRNO_CODES[code] ?? ERRNO_CODES.EIO);
  };
  const readOnlyError = () => new FS.ErrnoError(ERRNO_CODES.EROFS);
  const stat = (p) => {
    try {
      return op_trz_fs_stat(p);
    } catch (e) {
      throw errno(e);
    }
  };

  const node_ops = {
    getattr(node) {
      return {
        dev: 1,
        ino: node.id,
        mode: node.mode,
        nlink: 1,
        uid: 0,
        gid: 0,
        rdev: 0,
        size: node.trzSize,
        atime: new Date(0),
        mtime: new Date(0),
        ctime: new Date(0),
        blksize: 4096,
        blocks: Math.ceil(node.trzSize / 4096),
      };
    },
    setattr() {
      throw readOnlyError();
    },
    lookup(parent, name) {
      const p = `${parent.trzPath === "/" ? "" : parent.trzPath}/${name}`;
      const s = stat(p);
      if (s === null) throw new FS.ErrnoError(ERRNO_CODES.ENOENT);
      return createNode(parent, name, s.is_dir, s.size, p);
    },
    readdir(node) {
      try {
        return [".", "..", ...op_trz_fs_readdir(node.trzPath).map(([name]) => name)];
      } catch (e) {
        throw errno(e);
      }
    },
    mknod: () => {
      throw readOnlyError();
    },
    rename: () => {
      throw readOnlyError();
    },
    unlink: () => {
      throw readOnlyError();
    },
    rmdir: () => {
      throw readOnlyError();
    },
    symlink: () => {
      throw readOnlyError();
    },
    readlink: () => {
      throw new FS.ErrnoError(ERRNO_CODES.EINVAL);
    },
  };

  const stream_ops = {
    open(stream) {
      if (FS.isDir(stream.node.mode)) return;
      if ((stream.flags & 3) !== 0) throw readOnlyError(); // O_WRONLY / O_RDWR
      if (!stream.node.trzContents) {
        try {
          stream.node.trzContents = op_trz_fs_read(stream.node.trzPath);
        } catch (e) {
          throw errno(e);
        }
      }
    },
    close() {},
    read(stream, buffer, offset, length, position) {
      const contents = stream.node.trzContents;
      if (position >= contents.length) return 0;
      const size = Math.min(contents.length - position, length);
      buffer.set(contents.subarray(position, position + size), offset);
      return size;
    },
    write() {
      throw readOnlyError();
    },
    llseek(stream, offset, whence) {
      let position = offset;
      if (whence === 1) position += stream.position;
      else if (whence === 2 && FS.isFile(stream.node.mode)) position += stream.node.trzSize;
      if (position < 0) throw new FS.ErrnoError(ERRNO_CODES.EINVAL);
      return position;
    },
  };

  function createNode(parent, name, isDir, size, vfsPath) {
    const node = FS.createNode(parent, name, isDir ? 0o40555 : 0o100444, 0);
    node.node_ops = node_ops;
    node.stream_ops = stream_ops;
    node.trzPath = vfsPath;
    node.trzSize = size;
    return node;
  }

  return {
    mount(mount) {
      const root = mount.opts.root ?? "/";
      const s = stat(root);
      if (s === null || !s.is_dir) throw new FS.ErrnoError(ERRNO_CODES.ENOTDIR);
      return createNode(null, "/", true, 0, root);
    },
  };
}

// Mount the VFS directory `root` at `mountpoint` in Pyodide's filesystem (created if needed).
export function mountVfs(pyodide, mountpoint, root = mountpoint) {
  const { FS, ERRNO_CODES } = pyodide;
  FS.mkdirTree(mountpoint);
  FS.mount(vfsEmscriptenFs(FS, ERRNO_CODES), { root }, mountpoint);
}
