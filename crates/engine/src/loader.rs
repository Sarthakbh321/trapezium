//! ES module loader. Three kinds of specifier load, none of them from the host OS:
//!
//! - `file:///…`: guest modules in the VFS. The host resolves them (Node's algorithm) and loads
//!   them (TypeScript type-stripped). CommonJS modules are wrapped in an ES facade.
//! - `node:<name>`: the built-in Node modules implemented in `js/node.js`.
//! - `asset:///…`: the engine's read-only assets (Pyodide).

use deno_core::{
    ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader, ModuleResolveResponse,
    ModuleSource, ModuleSourceCode, ModuleSpecifier, ModuleType, ResolutionKind, resolve_import,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use deno_error::JsErrorBox;
use trapezium_ipc::{Call, ModuleFormat, Reply, ResolveMode};

use crate::{GUEST_CWD, SharedAssets, SharedCalls};

/// How guest code reaches the engine's internal helpers (defined in `js/node.js`).
pub(crate) const INTERNAL: &str = "globalThis[Symbol.for(\"trapezium.internal\")]";

/// The named exports of each built-in module, so `import { readFileSync } from "node:fs"` works.
fn builtin_exports(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "fs" => &[
            "constants",
            "F_OK",
            "R_OK",
            "W_OK",
            "X_OK",
            "Stats",
            "Dirent",
            "existsSync",
            "statSync",
            "readFileSync",
            "readdirSync",
            "realpathSync",
            "accessSync",
            "writeFileSync",
            "appendFileSync",
            "mkdirSync",
            "mkdtempSync",
            "rmSync",
            "rmdirSync",
            "unlinkSync",
            "renameSync",
            "copyFileSync",
            "cpSync",
            "truncateSync",
            "chmodSync",
            "chownSync",
            "utimesSync",
            "symlinkSync",
            "linkSync",
            "readlinkSync",
            "openSync",
            "closeSync",
            "readSync",
            "writeSync",
            "fstatSync",
            "ftruncateSync",
            "fsyncSync",
            "fdatasyncSync",
            "createWriteStream",
            "createReadStream",
            "WriteStream",
            "ReadStream",
            "lstatSync",
            "lutimesSync",
            "lchownSync",
            "fchmodSync",
            "futimesSync",
            "promises",
            "readFile",
            "readdir",
            "stat",
            "lstat",
            "realpath",
            "access",
            "writeFile",
            "appendFile",
            "mkdir",
            "mkdtemp",
            "rm",
            "rmdir",
            "unlink",
            "rename",
            "copyFile",
            "cp",
            "truncate",
            "chmod",
            "chown",
            "utimes",
            "symlink",
            "link",
            "readlink",
            "open",
            "close",
            "fstat",
            "ftruncate",
            "fsync",
            "write",
            "read",
            "exists",
        ],
        "path" => &[
            "basename",
            "delimiter",
            "dirname",
            "extname",
            "format",
            "isAbsolute",
            "join",
            "normalize",
            "parse",
            "posix",
            "relative",
            "resolve",
            "sep",
        ],
        "buffer" => &["Buffer"],
        "process" => &[
            "argv", "cwd", "env", "nextTick", "platform", "version", "versions",
        ],
        "url" => &["fileURLToPath", "pathToFileURL"],
        "util" => &[
            "deprecate",
            "format",
            "inherits",
            "inspect",
            "promisify",
            "types",
            "TextDecoder",
            "TextEncoder",
        ],
        _ => return None,
    })
}

/// Modules whose code the host sent with `RunCode`: they resolve to themselves and are never read
/// from the VFS.
pub(crate) type CodeModules = Rc<RefCell<HashSet<ModuleSpecifier>>>;

pub(crate) struct Loader {
    assets: SharedAssets,
    calls: SharedCalls,
    code_modules: CodeModules,
}

impl Loader {
    pub(crate) fn new(assets: SharedAssets, calls: SharedCalls, code_modules: CodeModules) -> Self {
        Self {
            assets,
            calls,
            code_modules,
        }
    }

    fn resolve_guest(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Result<ModuleSpecifier, JsErrorBox> {
        let referrer_path = ModuleSpecifier::parse(referrer)
            .ok()
            .filter(|u| u.scheme() == "file")
            .and_then(|u| u.to_file_path().ok())
            .and_then(|p| p.to_str().map(str::to_owned))
            // Classic scripts (`Engine::eval`) import relative to the working directory.
            .unwrap_or_else(|| format!("{GUEST_CWD}/"));
        let specifier = match ModuleSpecifier::parse(specifier) {
            Ok(url) if url.scheme() == "file" => url
                .to_file_path()
                .ok()
                .and_then(|p| p.to_str().map(str::to_owned))
                .unwrap_or_else(|| specifier.to_owned()),
            _ => specifier.to_owned(),
        };
        let reply = self.calls.call(
            Call::Resolve {
                specifier,
                referrer: referrer_path,
                mode: ResolveMode::Import,
            },
            &[],
        );
        match reply {
            Ok((Reply::Resolved { path }, _)) if path.starts_with("node:") => {
                ModuleSpecifier::parse(&path).map_err(JsErrorBox::from_err)
            }
            Ok((Reply::Resolved { path }, _)) => ModuleSpecifier::from_file_path(&path)
                .map_err(|()| JsErrorBox::type_error(format!("bad module path {path}"))),
            Ok((other, _)) => Err(JsErrorBox::type_error(format!(
                "unexpected reply {other:?}"
            ))),
            Err(e) => Err(JsErrorBox::type_error(e.message)),
        }
    }

    fn load_guest(&self, specifier: &ModuleSpecifier) -> Result<ModuleSource, JsErrorBox> {
        let path = specifier
            .to_file_path()
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .ok_or_else(|| JsErrorBox::type_error(format!("Module not found: {specifier}")))?;
        let (format, body) = match self
            .calls
            .call(Call::LoadModule { path: path.clone() }, &[])
        {
            Ok((Reply::Module { format }, body)) => (format, body),
            Ok((other, _)) => {
                return Err(JsErrorBox::type_error(format!(
                    "unexpected reply {other:?}"
                )));
            }
            Err(e) => return Err(JsErrorBox::type_error(e.message)),
        };
        let (module_type, code) = match format {
            ModuleFormat::Esm => (ModuleType::JavaScript, body),
            ModuleFormat::Json => (ModuleType::Json, body),
            ModuleFormat::CommonJs => {
                // CommonJS runs through `require` (so its cache is shared); ESM importers get
                // `module.exports` as the default export.
                let path = serde_json::to_string(&path).unwrap_or_default();
                let facade = format!(
                    "const m = {INTERNAL}.requireCjs({path});\nexport default m;\nexport {{ m as \"module.exports\" }};\n"
                );
                (ModuleType::JavaScript, facade.into_bytes())
            }
        };
        Ok(ModuleSource::new(
            module_type,
            ModuleSourceCode::Bytes(code.into_boxed_slice().into()),
            specifier,
            None,
        ))
    }
}

fn builtin_facade(specifier: &ModuleSpecifier) -> Result<ModuleSource, JsErrorBox> {
    let name = specifier.path();
    let exports = builtin_exports(name)
        .ok_or_else(|| JsErrorBox::type_error(format!("Module not found: {specifier}")))?;
    let name_json = serde_json::to_string(name).unwrap_or_default();
    let mut code = format!("const m = {INTERNAL}.builtin({name_json});\nexport default m;\n");
    for export in exports {
        code.push_str(&format!("export const {export} = m.{export};\n"));
    }
    Ok(ModuleSource::new(
        ModuleType::JavaScript,
        ModuleSourceCode::Bytes(code.into_bytes().into_boxed_slice().into()),
        specifier,
        None,
    ))
}

impl ModuleLoader for Loader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
        _kind: ResolutionKind,
    ) -> ModuleResolveResponse {
        // Assets import each other by URL; nothing else may import an asset except by `asset:`.
        if specifier.starts_with("asset:") || referrer.starts_with("asset:") {
            return resolve_import(specifier, referrer).map_err(JsErrorBox::from_err);
        }
        if let Ok(url) = ModuleSpecifier::parse(specifier)
            && self.code_modules.borrow().contains(&url)
        {
            return Ok(url);
        }
        self.resolve_guest(specifier, referrer)
    }

    fn load(
        &self,
        specifier: &ModuleSpecifier,
        _referrer: Option<&ModuleLoadReferrer>,
        _options: ModuleLoadOptions,
    ) -> ModuleLoadResponse {
        let result = match specifier.scheme() {
            "asset" => match self.assets.read(specifier.path()) {
                Some(bytes) => Ok(ModuleSource::new(
                    ModuleType::JavaScript,
                    ModuleSourceCode::Bytes(bytes.to_vec().into_boxed_slice().into()),
                    specifier,
                    None,
                )),
                None => Err(JsErrorBox::type_error(format!(
                    "Module not found: {specifier}"
                ))),
            },
            "node" => builtin_facade(specifier),
            "file" => self.load_guest(specifier),
            _ => Err(JsErrorBox::type_error(format!(
                "Module not found: {specifier}"
            ))),
        };
        ModuleLoadResponse::Sync(result)
    }
}
