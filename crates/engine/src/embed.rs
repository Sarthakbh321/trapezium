//! Deno's extension scripts, compiled in (see `build.rs`) in place of the build-machine paths
//! deno_core records for them.

use std::borrow::Cow;
use std::path::{Component, PathBuf};

use deno_core::{Extension, ExtensionFileSource, ExtensionFileSourceCode, FastStaticString};

include!(concat!(env!("OUT_DIR"), "/deno_sources.rs"));

/// The extension with every script that deno_core would read from disk replaced by its embedded
/// copy.
///
/// # Panics
///
/// If a script wasn't embedded: `build.rs` and the extension crates disagree, a build bug the
/// engine tests catch.
pub(crate) fn embedded(mut extension: Extension) -> Extension {
    extension.js_files = replace(&extension.js_files);
    extension.esm_files = replace(&extension.esm_files);
    extension.lazy_loaded_esm_files = replace(&extension.lazy_loaded_esm_files);
    extension.lazy_loaded_js_files = replace(&extension.lazy_loaded_js_files);
    extension
}

fn replace(files: &[ExtensionFileSource]) -> Cow<'static, [ExtensionFileSource]> {
    Cow::Owned(
        files
            .iter()
            .map(|file| match file.code {
                ExtensionFileSourceCode::LoadedFromFsDuringSnapshot(path) => {
                    let key = normalize(path);
                    let code = SOURCES
                        .iter()
                        .find(|(path, _)| *path == key)
                        .map(|(_, code)| *code)
                        .unwrap_or_else(|| panic!("{} is not embedded ({path})", file.specifier));
                    ExtensionFileSource::new(file.specifier, code)
                }
                _ => file.clone(),
            })
            .collect(),
    )
}

/// The path without `.` components, as `build.rs` keys the embedded scripts.
fn normalize(path: &str) -> String {
    PathBuf::from(path)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::embedded;

    #[test]
    fn no_extension_script_is_read_from_disk() {
        let extensions = [
            embedded(deno_webidl::deno_webidl::init()),
            embedded(deno_web::deno_web::init(
                Arc::new(deno_web::BlobStore::default()),
                None,
                false,
                deno_web::InMemoryBroadcastChannel::default(),
            )),
            embedded(deno_fetch::deno_fetch::init(deno_fetch::Options::default())),
        ];
        let mut scripts = 0;
        for extension in &extensions {
            for file in extension
                .js_files
                .iter()
                .chain(extension.esm_files.iter())
                .chain(extension.lazy_loaded_esm_files.iter())
                .chain(extension.lazy_loaded_js_files.iter())
            {
                assert!(
                    file.is_runtime_loadable(),
                    "{} is read from disk",
                    file.specifier
                );
                scripts += 1;
            }
        }
        assert!(scripts > 0);
    }
}
