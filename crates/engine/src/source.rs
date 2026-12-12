//! Guest source, made ready to run: TypeScript types stripped, the module format detected from
//! syntax when the host couldn't tell, and the export names of CommonJS modules found.
//!
//! This parses guest-written files, so it runs here in the locked-down worker and never on the
//! host (ADR 0027): source that crashes a parser (a stack overflow on deep nesting) costs this
//! worker, not the host.

use std::collections::{BTreeSet, HashSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use trapezium_ipc::{Call, CallError, ErrorCode, HostCalls, ModuleFormat, Reply, ResolveMode};

/// At most this many modules are analysed for one CommonJS import, re-exports included.
pub(crate) const MAX_CJS_MODULES: usize = 256;

/// Load the module at `path` from the host and make it ready to run.
///
/// # Errors
///
/// The host's error, or a [`ErrorCode::Module`] error for source that isn't UTF-8 or TypeScript
/// that doesn't parse.
pub(crate) fn load(calls: &dyn HostCalls, path: &str) -> Result<(ModuleFormat, String), CallError> {
    match calls.call(
        Call::LoadModule {
            path: path.to_owned(),
        },
        &[],
    )? {
        (Reply::Module { format }, body) => prepare(path, format, body),
        (other, _) => Err(CallError::new(
            ErrorCode::Invalid,
            format!("unexpected reply {other:?}"),
        )),
    }
}

/// Strip types from TypeScript (by `path`'s extension), then settle the format: the host's answer
/// if it had one, else Node's syntax detection.
fn prepare(
    path: &str,
    format: Option<ModuleFormat>,
    body: Vec<u8>,
) -> Result<(ModuleFormat, String), CallError> {
    let source = String::from_utf8(body)
        .map_err(|_| CallError::new(ErrorCode::Module, format!("{path} isn't UTF-8")))?;
    let code = if is_typescript(path) {
        strip_types(path, source).map_err(|message| CallError::new(ErrorCode::Module, message))?
    } else {
        source
    };
    let format = format.unwrap_or_else(|| {
        if has_module_syntax(&code) {
            ModuleFormat::Esm
        } else {
            ModuleFormat::CommonJs
        }
    });
    Ok((format, code))
}

/// Whether `path` names a TypeScript file (`.ts`, `.mts`, `.cts`).
pub(crate) fn is_typescript(path: &str) -> bool {
    matches!(
        Path::new(path).extension().and_then(|e| e.to_str()),
        Some("ts" | "mts" | "cts")
    )
}

/// The names the CommonJS module at `path` exports, its re-exports followed (Node's
/// `cjsPreparseModuleExports`). A re-export that doesn't resolve, is built in or isn't CommonJS
/// adds nothing, as in Node.
///
/// # Errors
///
/// Only if `path` itself can't be loaded.
pub(crate) fn cjs_exports(calls: &dyn HostCalls, path: &str) -> Result<Vec<String>, CallError> {
    let mut names = BTreeSet::new();
    let mut seen = HashSet::new();
    let mut queue = vec![path.to_owned()];
    while let Some(module) = queue.pop() {
        if seen.len() >= MAX_CJS_MODULES || !seen.insert(module.clone()) {
            continue;
        }
        let (format, code) = match load(calls, &module) {
            Ok(loaded) => loaded,
            Err(e) if module == path => return Err(e),
            Err(_) => continue,
        };
        if format != ModuleFormat::CommonJs {
            continue;
        }
        let analysis = crate::cjs::analyze(&code);
        names.extend(analysis.exports);
        for specifier in analysis.reexports {
            let resolved = calls.call(
                Call::Resolve {
                    specifier,
                    referrer: module.clone(),
                    mode: ResolveMode::Require,
                },
                &[],
            );
            if let Ok((Reply::Resolved { path: target }, _)) = resolved
                && !target.starts_with("node:")
            {
                queue.push(target);
            }
        }
    }
    names.remove("default");
    Ok(names.into_iter().collect())
}

/// Node's syntax detection, for a `.js` file whose package doesn't say: it's an ES module if it
/// has `import` or `export` statements, otherwise CommonJS. Source that doesn't parse is left to
/// the engine (as CommonJS) to report.
fn has_module_syntax(source: &str) -> bool {
    use swc_common::sync::Lrc;
    use swc_common::{FileName, GLOBALS, Globals, SourceMap};
    use swc_ecma_ast::{EsVersion, Program};
    use swc_ecma_parser::{Syntax, parse_file_as_program};

    let cm: Lrc<SourceMap> = Lrc::default();
    let file = cm.new_source_file(Lrc::new(FileName::Anon), source.to_owned());
    let parsed = GLOBALS.set(&Globals::new(), || {
        parse_file_as_program(
            &file,
            Syntax::Es(swc_ecma_parser::EsSyntax::default()),
            EsVersion::latest(),
            None,
            &mut Vec::new(),
        )
    });
    matches!(parsed, Ok(Program::Module(m)) if !m.body.is_empty() && m.body.iter().any(|item| item.is_module_decl()))
}

/// A `Write` sink that collects swc's diagnostics.
#[derive(Clone, Default)]
struct Diagnostics(Arc<Mutex<Vec<u8>>>);

impl io::Write for Diagnostics {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Remove TypeScript syntax, as Node does. Erasable syntax is blanked out in place (line and
/// column numbers stay correct); `enum`, `namespace` and parameter properties are transformed.
///
/// # Errors
///
/// The message for TypeScript that doesn't parse, naming `path`.
pub(crate) fn strip_types(path: &str, source: String) -> Result<String, String> {
    use swc_common::errors::Handler;
    use swc_common::sync::Lrc;
    use swc_common::{GLOBALS, Globals, SourceMap};
    use swc_ts_fast_strip::{ErrorCode as TsCode, Mode, Options, operate};

    let run = |mode: Mode, source: String| {
        let cm: Lrc<SourceMap> = Lrc::default();
        let diagnostics = Diagnostics::default();
        let handler = Handler::with_emitter_writer(Box::new(diagnostics.clone()), Some(cm.clone()));
        let options = Options {
            filename: Some(path.to_owned()),
            mode,
            ..Options::default()
        };
        let result = GLOBALS.set(&Globals::new(), || operate(&cm, &handler, source, options));
        let messages =
            String::from_utf8_lossy(&diagnostics.0.lock().unwrap_or_else(PoisonError::into_inner))
                .into_owned();
        (result, messages)
    };

    let (result, messages) = match run(Mode::StripOnly, source.clone()) {
        (Err(e), _) if matches!(e.code, TsCode::UnsupportedSyntax) => run(Mode::Transform, source),
        other => other,
    };
    result.map(|out| out.code).map_err(|e| {
        let detail = if messages.trim().is_empty() {
            e.to_string()
        } else {
            messages.trim().to_owned()
        };
        format!("TypeScript error in {path}: {detail}")
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use trapezium_core::calls::VfsCalls;
    use trapezium_vfs::Vfs;

    fn calls_with(files: &[(&str, &str)]) -> VfsCalls {
        let mut vfs = Vfs::new();
        for (path, text) in files {
            let dir = Path::new(path).parent().and_then(Path::to_str).unwrap();
            vfs.create_dir_all(dir).unwrap();
            vfs.write(path, text.as_bytes().to_vec()).unwrap();
        }
        VfsCalls::new(vfs)
    }

    #[test]
    fn detects_module_formats() {
        let calls = calls_with(&[
            ("/w/esm.ts", "import x from 'y';\nconst a: number = 1;"),
            ("/w/cjs.js", "module.exports = 1;"),
            ("/w/data.json", "{}"),
            ("/w/node_modules/m/package.json", r#"{"type":"module"}"#),
            ("/w/node_modules/m/i.js", "export default 1"),
            ("/w/node_modules/c/package.json", r#"{"type":"commonjs"}"#),
            ("/w/node_modules/c/i.js", "export default 1"),
            // No `type`: decided by syntax, as Node does.
            ("/w/node_modules/u/package.json", r#"{"name":"u"}"#),
            (
                "/w/node_modules/u/esm.js",
                "const a = 1;\nexport default a;",
            ),
            (
                "/w/node_modules/u/cjs.js",
                "const x = require('x');\nmodule.exports = x;",
            ),
            (
                "/w/node_modules/u/dynamic.js",
                "module.exports = () => import('x');",
            ),
            ("/w/node_modules/u/broken.js", "export default ("),
        ]);
        let format = |p: &str| load(&calls, p).unwrap().0;
        assert_eq!(format("/w/esm.ts"), ModuleFormat::Esm);
        assert_eq!(format("/w/cjs.js"), ModuleFormat::CommonJs);
        assert_eq!(format("/w/data.json"), ModuleFormat::Json);
        assert_eq!(format("/w/node_modules/m/i.js"), ModuleFormat::Esm);
        assert_eq!(format("/w/node_modules/c/i.js"), ModuleFormat::CommonJs);
        assert_eq!(format("/w/node_modules/u/esm.js"), ModuleFormat::Esm);
        assert_eq!(format("/w/node_modules/u/cjs.js"), ModuleFormat::CommonJs);
        assert_eq!(
            format("/w/node_modules/u/dynamic.js"),
            ModuleFormat::CommonJs
        );
        assert_eq!(
            format("/w/node_modules/u/broken.js"),
            ModuleFormat::CommonJs
        );
        let (_, code) = load(&calls, "/w/esm.ts").unwrap();
        assert!(!code.contains("number"), "{code}");
    }

    #[test]
    fn finds_commonjs_export_names_following_reexports() {
        let mut files = vec![
            (
                "/w/lib.cts",
                "const x: number = 1;\nexports.typed = x;\nmodule.exports.b = require('./more');\n__exportStar(require('./esm.mjs'), exports);\n__exportStar(require('fs'), exports);\n__exportStar(require('./missing'), exports);\n__exportStar(require('./chain0'), exports);",
            ),
            ("/w/esm.mjs", "export const esm = 1;"),
            ("/w/more.js", "exports.more = 1;"),
        ];
        // A chain longer than the cap is cut off: at most MAX_CJS_MODULES files are parsed.
        let chain: Vec<(String, String)> = (0..MAX_CJS_MODULES + 10)
            .map(|i| {
                (
                    format!("/w/chain{i}.js"),
                    format!(
                        "exports.c{i} = 1;\n__exportStar(require('./chain{}'));",
                        i + 1
                    ),
                )
            })
            .collect();
        files.extend(chain.iter().map(|(p, c)| (p.as_str(), c.as_str())));
        let calls = calls_with(&files);
        let names = cjs_exports(&calls, "/w/lib.cts").unwrap();
        assert!(
            names.starts_with(&["b".to_owned(), "c0".to_owned()]),
            "{names:?}"
        );
        assert!(names.contains(&"typed".to_owned()));
        assert!(
            !names.iter().any(|n| n == "more" || n == "esm"),
            "{names:?}"
        );
        // lib.cts and esm.mjs count towards the cap, so the chain gets the rest.
        assert_eq!(names.len(), 2 + MAX_CJS_MODULES - 2);
        assert_eq!(
            cjs_exports(&calls, "/w/nope.js").unwrap_err().code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn strips_types_keeping_positions_and_transforms_enums() {
        let out = strip_types("/a.ts", "const a: number = 1;\nlet b = a as any;\n".into()).unwrap();
        assert_eq!(out.lines().count(), 2);
        assert!(out.starts_with("const a") && !out.contains("number") && !out.contains(" as "));
        let out = strip_types("/e.ts", "enum E { A, B }\nconsole.log(E.B);".into()).unwrap();
        assert!(!out.contains("enum"), "{out}");
        let err = strip_types("/bad.ts", "const = ;".into()).unwrap_err();
        assert!(err.contains("TypeScript error in /bad.ts"), "{err}");
    }
}
