//! ES module loader over [`Assets`]. Only `file:///…` specifiers that name an asset load; there is no
//! network, no `node:` and no host filesystem.

use deno_core::{
    ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader, ModuleResolveResponse,
    ModuleSource, ModuleSourceCode, ModuleSpecifier, ModuleType, ResolutionKind, resolve_import,
};
use deno_error::JsErrorBox;

use crate::Assets;

pub(crate) struct AssetLoader {
    assets: Assets,
}

impl AssetLoader {
    pub(crate) fn new(assets: Assets) -> Self {
        Self { assets }
    }
}

impl ModuleLoader for AssetLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
        _kind: ResolutionKind,
    ) -> ModuleResolveResponse {
        let referrer = if referrer.starts_with("file://") {
            referrer
        } else {
            "file:///"
        };
        resolve_import(specifier, referrer).map_err(JsErrorBox::from_err)
    }

    fn load(
        &self,
        specifier: &ModuleSpecifier,
        _referrer: Option<&ModuleLoadReferrer>,
        _options: ModuleLoadOptions,
    ) -> ModuleLoadResponse {
        let found = (specifier.scheme() == "file")
            .then(|| self.assets.get(specifier.path()))
            .flatten();
        let result = match found {
            Some(bytes) => Ok(ModuleSource::new(
                ModuleType::JavaScript,
                ModuleSourceCode::Bytes(bytes.to_vec().into_boxed_slice().into()),
                specifier,
                None,
            )),
            None => Err(JsErrorBox::type_error(format!(
                "Module not found: {specifier}"
            ))),
        };
        ModuleLoadResponse::Sync(result)
    }
}
