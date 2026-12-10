//! Pyodide's own packages: the wheels the Pyodide project builds for WebAssembly (numpy, pandas,
//! scipy, ...), listed with their versions, dependencies and hashes in the distribution's
//! `pyodide-lock.json`.
//!
//! The host resolves names against the lock file, downloads the files from the Pyodide package
//! index and checks each against the lock's sha256. Loading them into the interpreter is Pyodide's
//! own `loadPackage` (it also sets up their shared libraries), which reads the verified files from
//! the engine's asset store: the guest never fetches anything itself.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Fetch, PkgError};

/// One package in the lock file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LockPackage {
    pub name: String,
    pub version: String,
    pub file_name: String,
    pub sha256: String,
    /// Lock keys of the packages it needs.
    #[serde(default)]
    pub depends: Vec<String>,
}

impl LockPackage {
    /// Whether the file is a pure-Python wheel (no compiled code), which PyPI could also provide.
    #[must_use]
    pub fn is_pure(&self) -> bool {
        self.file_name.ends_with("-none-any.whl")
    }
}

#[derive(Deserialize)]
struct LockFile {
    packages: BTreeMap<String, LockPackage>,
}

/// A parsed `pyodide-lock.json`.
#[derive(Clone, Debug, Default)]
pub struct Lock {
    /// Keyed by normalized name.
    packages: BTreeMap<String, LockPackage>,
}

/// A package name in PEP 503 normal form: lowercase, runs of `-`, `_`, `.` as one `-`.
#[must_use]
pub fn normalize(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut sep = false;
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            sep = true;
        } else {
            if sep && !out.is_empty() {
                out.push('-');
            }
            sep = false;
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

impl Lock {
    /// Parse the lock file's JSON.
    ///
    /// # Errors
    ///
    /// [`PkgError::BadResponse`] when it isn't a lock file.
    pub fn parse(json: &[u8]) -> Result<Self, PkgError> {
        let file: LockFile = serde_json::from_slice(json).map_err(|e| PkgError::BadResponse {
            url: "pyodide-lock.json".into(),
            message: e.to_string(),
        })?;
        let packages = file
            .packages
            .into_iter()
            .map(|(key, package)| (normalize(&key), package))
            .collect();
        Ok(Self { packages })
    }

    /// The package called `name` (any spelling), if Pyodide provides it.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&LockPackage> {
        self.packages.get(&normalize(name))
    }

    /// The packages `names` and everything they depend on, each once, dependencies first.
    ///
    /// # Errors
    ///
    /// [`PkgError::NotFound`] if a name (or a dependency the lock lists) isn't in the lock.
    pub fn closure<'a>(
        &'a self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<&'a LockPackage>, PkgError> {
        fn visit<'a>(
            lock: &'a Lock,
            name: &str,
            seen: &mut BTreeSet<String>,
            out: &mut Vec<&'a LockPackage>,
        ) -> Result<(), PkgError> {
            let key = normalize(name);
            if !seen.insert(key.clone()) {
                return Ok(());
            }
            let package = lock.packages.get(&key).ok_or_else(|| {
                PkgError::NotFound(format!("{name} isn't one of Pyodide's packages"))
            })?;
            for dep in &package.depends {
                visit(lock, dep, seen, out)?;
            }
            out.push(package);
            Ok(())
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for name in names {
            visit(self, name, &mut seen, &mut out)?;
        }
        Ok(out)
    }
}

/// Whether `bytes` are the file the lock describes.
#[must_use]
pub fn verify(package: &LockPackage, bytes: &[u8]) -> bool {
    crate::hex(&Sha256::digest(bytes)).eq_ignore_ascii_case(&package.sha256)
}

/// Download `package`'s file from the Pyodide package index at `index_url` and check its hash.
///
/// # Errors
///
/// [`PkgError::Fetch`], or [`PkgError::Integrity`] when the bytes don't match the lock.
pub fn download(
    fetch: &dyn Fetch,
    index_url: &str,
    package: &LockPackage,
) -> Result<Vec<u8>, PkgError> {
    let url = format!("{}/{}", index_url.trim_end_matches('/'), package.file_name);
    let bytes = fetch.get(&url, "application/octet-stream")?;
    if !verify(package, &bytes) {
        return Err(PkgError::Integrity { url });
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const LOCK: &str = r#"{
      "info": {"python": "3.14.2"},
      "packages": {
        "pandas": {"name": "pandas", "version": "3.0.2", "file_name": "pandas-3.0.2-cp314-cp314-pyemscripten_2026_0_wasm32.whl",
                   "sha256": "aa", "depends": ["numpy", "python-dateutil"], "imports": ["pandas"]},
        "numpy": {"name": "numpy", "version": "2.4.6", "file_name": "numpy-2.4.6-cp314-cp314-pyemscripten_2026_0_wasm32.whl",
                  "sha256": "bb", "depends": []},
        "python-dateutil": {"name": "python-dateutil", "version": "2.9.0", "file_name": "python_dateutil-2.9.0-py2.py3-none-any.whl",
                            "sha256": "cc", "depends": ["six"]},
        "six": {"name": "six", "version": "1.17.0", "file_name": "six-1.17.0-py2.py3-none-any.whl", "sha256": "dd"},
        "broken": {"name": "broken", "version": "1", "file_name": "broken-1-py3-none-any.whl", "sha256": "ee", "depends": ["missing"]}
      }
    }"#;

    #[test]
    fn normalizes_names() {
        assert_eq!(normalize("Python_Dateutil"), "python-dateutil");
        assert_eq!(normalize("a.-_b"), "a-b");
        assert_eq!(normalize("_a_"), "a");
    }

    #[test]
    fn resolves_dependencies_first() {
        let lock = Lock::parse(LOCK.as_bytes()).unwrap();
        assert_eq!(lock.get("Python_Dateutil").unwrap().version, "2.9.0");
        let names: Vec<&str> = lock
            .closure(["pandas", "six"])
            .unwrap()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["numpy", "six", "python-dateutil", "pandas"]);
        assert!(matches!(
            lock.closure(["broken"]),
            Err(PkgError::NotFound(_))
        ));
        assert!(matches!(lock.closure(["nope"]), Err(PkgError::NotFound(_))));
        assert!(!lock.get("numpy").unwrap().is_pure());
        assert!(lock.get("six").unwrap().is_pure());
    }

    #[test]
    fn checks_hashes() {
        struct One(Vec<u8>);
        impl Fetch for One {
            fn get(&self, url: &str, _: &str) -> Result<Vec<u8>, PkgError> {
                assert_eq!(url, "https://cdn.example/full/six-1-py3-none-any.whl");
                Ok(self.0.clone())
            }
        }
        let package = LockPackage {
            name: "six".into(),
            version: "1".into(),
            file_name: "six-1-py3-none-any.whl".into(),
            sha256: crate::hex(&Sha256::digest(b"wheel")).to_uppercase(),
            depends: vec![],
        };
        let index = "https://cdn.example/full/";
        assert_eq!(
            download(&One(b"wheel".to_vec()), index, &package).unwrap(),
            b"wheel"
        );
        assert!(matches!(
            download(&One(b"other".to_vec()), index, &package),
            Err(PkgError::Integrity { .. })
        ));
        assert!(Lock::parse(b"{}").is_err());
    }
}
