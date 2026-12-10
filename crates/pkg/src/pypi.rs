//! PyPI: resolve requirements against a PEP 691 (JSON) simple index and unpack pure-Python wheels
//! into a `site-packages` directory.
//!
//! Only wheels tagged `py3`/`py2.py3`, ABI `none`, platform `any` are accepted: source
//! distributions would need a build (arbitrary code) and native wheels can't run in Pyodide.
//! Pyodide's own packages (numpy, pandas, ...) come from its distribution, not from here.
//!
//! Resolution is greedy: the newest version that satisfies the first requirement seen wins, and a
//! later requirement it doesn't satisfy is a [`PkgError::Conflict`] (no backtracking yet).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Cursor, Read};
use std::str::FromStr;

use pep508_rs::pep440_rs::{Version, VersionSpecifiers};
use pep508_rs::{
    ExtraName, MarkerEnvironment, MarkerEnvironmentBuilder, PackageName, Requirement, VerbatimUrl,
    VersionOrUrl,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use trapezium_vfs::Vfs;

use crate::{Fetch, Installed, PkgError, confined_join, write_file};

/// The public PyPI simple index.
pub const PYPI: &str = "https://pypi.org/simple/";

/// The default `site-packages` directory in the VFS.
pub const SITE_PACKAGES: &str = "/usr/local/lib/python3.14/site-packages";

const PEP691_JSON: &str = "application/vnd.pypi.simple.v1+json";

/// Largest unpacked size accepted for one wheel.
const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;

/// The environment markers of the Python that runs in the sandbox (Pyodide 314, CPython 3.14.2).
///
/// # Panics
///
/// Never: the versions are constants.
#[must_use]
#[allow(clippy::expect_used)]
pub fn pyodide_environment() -> MarkerEnvironment {
    MarkerEnvironment::try_from(MarkerEnvironmentBuilder {
        implementation_name: "cpython",
        implementation_version: "3.14.2",
        os_name: "posix",
        platform_machine: "wasm32",
        platform_python_implementation: "CPython",
        platform_release: "",
        platform_system: "Emscripten",
        platform_version: "",
        python_full_version: "3.14.2",
        python_version: "3.14",
        sys_platform: "emscripten",
    })
    .expect("constant versions parse")
}

#[derive(Debug, Deserialize)]
struct ProjectPage {
    #[serde(default)]
    files: Vec<FileEntry>,
}

#[derive(Debug, Deserialize)]
struct FileEntry {
    filename: String,
    url: String,
    #[serde(default)]
    hashes: HashMap<String, String>,
    #[serde(rename = "requires-python")]
    requires_python: Option<String>,
    #[serde(default)]
    yanked: Yanked,
}

#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum Yanked {
    #[default]
    No,
    Flag(bool),
    // The reason is informational; only its presence matters.
    Reason(#[allow(dead_code)] String),
}

impl Yanked {
    fn is_yanked(&self) -> bool {
        matches!(self, Self::Flag(true) | Self::Reason(_))
    }
}

/// A wheel we could install.
#[derive(Clone, Debug)]
struct Candidate {
    version: Version,
    filename: String,
    url: String,
    sha256: String,
}

/// A chosen package: its wheel and its (unevaluated) dependencies.
struct Chosen {
    candidate: Candidate,
    wheel: Vec<u8>,
    requires: Vec<Requirement<VerbatimUrl>>,
    /// Extras whose dependencies have been queued.
    extras: BTreeSet<ExtraName>,
}

/// Whether a wheel filename is pure Python 3: `{name}-{ver}(-{build})?-{py}-{abi}-{plat}.whl`
/// with a `py3*` python tag, ABI `none` and platform `any`. Returns the version part.
fn pure_wheel_version(filename: &str) -> Option<&str> {
    let stem = filename.strip_suffix(".whl")?;
    let parts: Vec<&str> = stem.split('-').collect();
    if !(5..=6).contains(&parts.len()) {
        return None;
    }
    let [py, abi, plat] = parts[parts.len() - 3..] else {
        return None;
    };
    let py3 = py.split('.').any(|t| t == "py3" || t == "py314");
    let none = abi.split('.').any(|t| t == "none");
    let any = plat.split('.').any(|t| t == "any");
    (py3 && none && any).then_some(parts[1])
}

struct Index<'a> {
    fetch: &'a dyn Fetch,
    url: url::Url,
    env: &'a MarkerEnvironment,
}

impl Index<'_> {
    fn candidates(&self, name: &PackageName) -> Result<Vec<Candidate>, PkgError> {
        let page_url = self
            .url
            .join(&format!("{name}/"))
            .map_err(|e| PkgError::InvalidSpec {
                spec: name.to_string(),
                message: e.to_string(),
            })?;
        let bad = |message: String| PkgError::BadResponse {
            url: page_url.to_string(),
            message,
        };
        let body = self.fetch.get(page_url.as_str(), PEP691_JSON)?;
        let page: ProjectPage = serde_json::from_slice(&body).map_err(|e| bad(e.to_string()))?;
        let python = self.env.python_full_version().version.clone();
        let mut out = Vec::new();
        for file in page.files {
            if file.yanked.is_yanked() {
                continue;
            }
            let Some(version) = pure_wheel_version(&file.filename) else {
                continue;
            };
            let Ok(version) = Version::from_str(version) else {
                continue;
            };
            if let Some(rp) = &file.requires_python {
                match VersionSpecifiers::from_str(rp) {
                    Ok(spec) if spec.contains(&python) => {}
                    _ => continue,
                }
            }
            let Some(sha256) = file.hashes.get("sha256") else {
                continue;
            };
            let url = page_url.join(&file.url).map_err(|e| bad(e.to_string()))?;
            out.push(Candidate {
                version,
                filename: file.filename,
                url: url.to_string(),
                sha256: sha256.to_ascii_lowercase(),
            });
        }
        Ok(out)
    }
}

/// The newest candidate the specifiers allow. Pre-releases only when a specifier names one.
fn best(candidates: Vec<Candidate>, spec: Option<&VersionSpecifiers>) -> Option<Candidate> {
    let allow_pre = spec.is_some_and(|s| s.iter().any(|v| v.any_prerelease()));
    candidates
        .into_iter()
        .filter(|c| allow_pre || !c.version.any_prerelease())
        .filter(|c| spec.is_none_or(|s| s.contains(&c.version)))
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Install `requirements` (PEP 508 strings, e.g. `rich>=13`, `httpx[http2]`) and their
/// dependencies into `site_packages`.
///
/// # Errors
///
/// Unparseable or unsatisfiable requirements, version conflicts, registry or network failures,
/// hash mismatches and bad wheels.
pub fn install(
    vfs: &mut Vfs,
    fetch: &dyn Fetch,
    index_url: &str,
    site_packages: &str,
    requirements: &[&str],
    env: &MarkerEnvironment,
) -> Result<Vec<Installed>, PkgError> {
    let site_packages = trapezium_vfs::normalize(site_packages)?;
    let index = Index {
        fetch,
        url: url::Url::parse(&format!("{}/", index_url.trim_end_matches('/'))).map_err(|e| {
            PkgError::InvalidSpec {
                spec: index_url.to_owned(),
                message: e.to_string(),
            }
        })?,
        env,
    };
    let mut queue: VecDeque<Requirement<VerbatimUrl>> = requirements
        .iter()
        .map(|r| {
            Requirement::from_str(r).map_err(|e| PkgError::InvalidSpec {
                spec: (*r).to_owned(),
                message: e.to_string(),
            })
        })
        .collect::<Result<_, _>>()?;
    let mut chosen: HashMap<PackageName, Chosen> = HashMap::new();
    let mut order: Vec<PackageName> = Vec::new();

    while let Some(req) = queue.pop_front() {
        let spec = match &req.version_or_url {
            None => None,
            Some(VersionOrUrl::VersionSpecifier(spec)) => Some(spec),
            Some(VersionOrUrl::Url(url)) => {
                return Err(PkgError::InvalidSpec {
                    spec: req.to_string(),
                    message: format!("direct URL requirements aren't supported ({url})"),
                });
            }
        };
        if let Some(existing) = chosen.get_mut(&req.name) {
            if spec.is_some_and(|s| !s.contains(&existing.candidate.version)) {
                return Err(PkgError::Conflict(format!(
                    "{} {} was chosen, but {req} is also required",
                    req.name, existing.candidate.version
                )));
            }
            let new_extras: Vec<ExtraName> = req
                .extras
                .iter()
                .filter(|e| !existing.extras.contains(*e))
                .cloned()
                .collect();
            if !new_extras.is_empty() {
                existing.extras.extend(new_extras);
                let extras: Vec<ExtraName> = existing.extras.iter().cloned().collect();
                queue_dependencies(&mut queue, &existing.requires, env, &extras);
            }
            continue;
        }

        let candidates = index.candidates(&req.name)?;
        let python = &env.python_full_version().version;
        if candidates.is_empty() {
            // Only native wheels or source distributions: nothing that runs in Pyodide.
            return Err(PkgError::NoCompatibleWheel(format!(
                "{} has no pure-Python wheel for Python {python}",
                req.name
            )));
        }
        let candidate = best(candidates, spec).ok_or_else(|| {
            PkgError::NotFound(format!(
                "no pure-Python wheel of {} matches {req} for Python {python}",
                req.name
            ))
        })?;
        let wheel = fetch.get(&candidate.url, "application/octet-stream")?;
        if hex(&Sha256::digest(&wheel)) != candidate.sha256 {
            return Err(PkgError::Integrity { url: candidate.url });
        }
        let requires = wheel_requirements(&wheel, &candidate.filename)?;
        let extras: Vec<ExtraName> = req.extras.clone();
        queue_dependencies(&mut queue, &requires, env, &extras);
        order.push(req.name.clone());
        chosen.insert(
            req.name.clone(),
            Chosen {
                candidate,
                wheel,
                requires,
                extras: extras.into_iter().collect(),
            },
        );
    }

    let mut installed = Vec::with_capacity(order.len());
    for name in order {
        let Some(c) = chosen.remove(&name) else {
            continue;
        };
        unpack(vfs, &site_packages, &c.candidate.filename, &c.wheel)?;
        installed.push(Installed {
            name: name.to_string(),
            version: c.candidate.version.to_string(),
            path: site_packages.clone(),
        });
    }
    Ok(installed)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn queue_dependencies(
    queue: &mut VecDeque<Requirement<VerbatimUrl>>,
    requires: &[Requirement<VerbatimUrl>],
    env: &MarkerEnvironment,
    extras: &[ExtraName],
) {
    for dep in requires {
        if dep.evaluate_markers(env, extras) {
            queue.push_back(dep.clone());
        }
    }
}

/// The `Requires-Dist` entries of a wheel's `*.dist-info/METADATA`.
fn wheel_requirements(
    wheel: &[u8],
    filename: &str,
) -> Result<Vec<Requirement<VerbatimUrl>>, PkgError> {
    let bad = |message: String| PkgError::Archive {
        name: filename.to_owned(),
        message,
    };
    let mut archive = zip::ZipArchive::new(Cursor::new(wheel)).map_err(|e| bad(e.to_string()))?;
    let metadata_name = (0..archive.len())
        .filter_map(|i| archive.name_for_index(i)?.ok().map(|n| n.into_owned()))
        .find(|n| n.ends_with(".dist-info/METADATA") && n.matches('/').count() == 1)
        .ok_or_else(|| bad("no .dist-info/METADATA".into()))?;
    let mut metadata = String::new();
    archive
        .by_name(&metadata_name)
        .map_err(|e| bad(e.to_string()))?
        .take(16 * 1024 * 1024)
        .read_to_string(&mut metadata)
        .map_err(|e| bad(e.to_string()))?;
    // Headers end at the first blank line; the body is the long description.
    metadata
        .lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix("Requires-Dist:"))
        .map(|value| {
            Requirement::from_str(value.trim()).map_err(|e| bad(format!("Requires-Dist: {e}")))
        })
        .collect()
}

/// Unpack a wheel into `site_packages`. `<name>.data/purelib|platlib/` go to `site_packages`;
/// scripts, headers and data files aren't installed. Links are skipped.
fn unpack(
    vfs: &mut Vfs,
    site_packages: &str,
    filename: &str,
    wheel: &[u8],
) -> Result<(), PkgError> {
    let bad = |message: String| PkgError::Archive {
        name: filename.to_owned(),
        message,
    };
    let mut archive = zip::ZipArchive::new(Cursor::new(wheel)).map_err(|e| bad(e.to_string()))?;
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| bad(e.to_string()))?;
        if file.is_dir() || file.is_symlink() {
            continue;
        }
        let name = file.name().map_err(|e| bad(e.to_string()))?.into_owned();
        let relative = match name.split_once(".data/") {
            Some((dist, rest)) if !dist.contains('/') => match rest.split_once('/') {
                Some(("purelib" | "platlib", inner)) => inner.to_owned(),
                _ => continue,
            },
            _ => name.clone(),
        };
        let dest = confined_join(site_packages, &relative, filename)?;
        total += file.size();
        if total > MAX_UNPACKED {
            return Err(bad("unpacks to more than 1 GiB".into()));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(file.size()).unwrap_or(0));
        file.read_to_end(&mut bytes)
            .map_err(|e| bad(e.to_string()))?;
        write_file(vfs, &dest, bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn accepts_only_pure_python_3_wheels() {
        assert_eq!(
            pure_wheel_version("rich-14.0.0-py3-none-any.whl"),
            Some("14.0.0")
        );
        assert_eq!(
            pure_wheel_version("six-1.17.0-py2.py3-none-any.whl"),
            Some("1.17.0")
        );
        assert_eq!(
            pure_wheel_version("a-1.0-1build-py3-none-any.whl"),
            Some("1.0")
        );
        assert_eq!(pure_wheel_version("a-1.0-py2-none-any.whl"), None);
        assert_eq!(
            pure_wheel_version("numpy-2.0-cp314-cp314-manylinux_2_17_x86_64.whl"),
            None
        );
        assert_eq!(pure_wheel_version("a-1.0.tar.gz"), None);
    }

    #[test]
    fn picks_newest_matching_release() {
        let c = |v: &str| Candidate {
            version: Version::from_str(v).unwrap(),
            filename: String::new(),
            url: String::new(),
            sha256: String::new(),
        };
        let all = || vec![c("1.0"), c("2.0"), c("3.0b1")];
        assert_eq!(best(all(), None).unwrap().version.to_string(), "2.0");
        let lt2 = VersionSpecifiers::from_str("<2").unwrap();
        assert_eq!(best(all(), Some(&lt2)).unwrap().version.to_string(), "1.0");
        let pre = VersionSpecifiers::from_str(">=3.0b1").unwrap();
        assert_eq!(
            best(all(), Some(&pre)).unwrap().version.to_string(),
            "3.0b1"
        );
    }

    #[test]
    fn environment_is_pyodide() {
        let env = pyodide_environment();
        let req: Requirement<VerbatimUrl> =
            Requirement::from_str("x; sys_platform == 'emscripten' and python_version >= '3.11'")
                .unwrap();
        assert!(req.evaluate_markers(&env, &[]));
    }
}
