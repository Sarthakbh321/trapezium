//! PyPI: resolve requirements against a PEP 691 (JSON) simple index and unpack pure-Python wheels
//! into a `site-packages` directory.
//!
//! Only wheels tagged `py3`/`py2.py3`, ABI `none`, platform `any` are accepted: source
//! distributions would need a build (arbitrary code) and native wheels can't run in Pyodide.
//! Pyodide's own packages (numpy, pandas, ...) come from its distribution: with a [`Lock`],
//! requirements it provides are taken from there (see [`install_with_lock`]).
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

use crate::pyodide::{Lock, LockPackage};
use crate::{Fetch, Installed, PkgError, confined_join, hex, write_file};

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
        let body = self
            .fetch
            .get_at_most(page_url.as_str(), PEP691_JSON, crate::MAX_METADATA)?;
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

/// The candidates the specifiers allow, newest first. Pre-releases only when a specifier names one.
fn ranked(candidates: Vec<Candidate>, spec: Option<&VersionSpecifiers>) -> Vec<Candidate> {
    let allow_pre = spec.is_some_and(|s| s.iter().any(|v| v.any_prerelease()));
    let mut out: Vec<Candidate> = candidates
        .into_iter()
        .filter(|c| allow_pre || !c.version.any_prerelease())
        .filter(|c| spec.is_none_or(|s| s.contains(&c.version)))
        .collect();
    out.sort_by(|a, b| b.version.cmp(&a.version));
    out
}

/// Releases of one package tried before giving up on finding one Pyodide's packages satisfy.
const MAX_RELEASES_TRIED: usize = 10;

/// Why `requires` can't be met with the lock's compiled packages, if it can't: a dependency that
/// only Pyodide builds, at a version the requirement excludes.
fn compiled_mismatch(
    lock: &Lock,
    requires: &[Requirement<VerbatimUrl>],
    env: &MarkerEnvironment,
    extras: &[ExtraName],
) -> Option<String> {
    requires
        .iter()
        .filter(|dep| dep.evaluate_markers(env, extras))
        .find_map(|dep| {
            let package = lock.get(dep.name.as_ref()).filter(|p| !p.is_pure())?;
            let Some(VersionOrUrl::VersionSpecifier(spec)) = &dep.version_or_url else {
                return None;
            };
            let version = Version::from_str(&package.version).ok()?;
            (!spec.contains(&version))
                .then(|| format!("needs {dep}, Pyodide has {}", package.version))
        })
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
    install_with_lock(
        vfs,
        fetch,
        index_url,
        site_packages,
        requirements,
        env,
        None,
    )
    .map(|done| done.wheels)
}

/// What [`install_with_lock`] chose.
#[derive(Debug, Default)]
pub struct PythonInstall {
    /// Wheels from the index, unpacked into `site_packages`.
    pub wheels: Vec<Installed>,
    /// Requirements an installed wheel already satisfied (nothing was written for them).
    pub satisfied: Vec<Installed>,
    /// Pyodide's packages to load (dependencies first), not downloaded yet: the caller fetches
    /// them with [`crate::pyodide::download`] and hands them to Pyodide.
    pub pyodide: Vec<LockPackage>,
}

/// [`install`], taking every requirement Pyodide's `lock` provides from Pyodide: when the lock's
/// version satisfies the requirement, or always for packages with compiled code (an index has no
/// WebAssembly builds). Pure-Python packages the lock's version doesn't satisfy come from the index.
///
/// # Errors
///
/// As [`install`]; [`PkgError::NotFound`] when the only build of a compiled package is Pyodide's
/// and its version doesn't match; [`PkgError::Conflict`] when Pyodide's and the index's copies of
/// a package would both be needed.
pub fn install_with_lock(
    vfs: &mut Vfs,
    fetch: &dyn Fetch,
    index_url: &str,
    site_packages: &str,
    requirements: &[&str],
    env: &MarkerEnvironment,
    lock: Option<&Lock>,
) -> Result<PythonInstall, PkgError> {
    install_with(
        vfs,
        fetch,
        index_url,
        site_packages,
        requirements,
        env,
        lock,
        false,
    )
}

/// [`install_with_lock`]. A requirement that a wheel already in `site_packages` satisfies is left
/// alone (as pip does), unless `upgrade` (`pip install -U`), which takes the newest release.
///
/// # Errors
///
/// As [`install_with_lock`].
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub fn install_with(
    vfs: &mut Vfs,
    fetch: &dyn Fetch,
    index_url: &str,
    site_packages: &str,
    requirements: &[&str],
    env: &MarkerEnvironment,
    lock: Option<&Lock>,
    upgrade: bool,
) -> Result<PythonInstall, PkgError> {
    let site_packages = trapezium_vfs::normalize(site_packages)?;
    let present = installed_dists(vfs, &site_packages);
    let mut satisfied: Vec<Installed> = Vec::new();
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
    // Requirements Pyodide provides: the lock's version, and the names in request order.
    let mut from_lock: HashMap<PackageName, Version> = HashMap::new();
    let mut lock_names: Vec<String> = Vec::new();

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
        if let Some(version) = from_lock.get(&req.name) {
            if spec.is_some_and(|s| !s.contains(version)) {
                return Err(PkgError::Conflict(format!(
                    "{} {version} (Pyodide's) was chosen, but {req} is also required",
                    req.name
                )));
            }
            continue;
        }
        if let Some(dist) = present.get(&req.name)
            && !upgrade
            && spec.is_none_or(|s| s.contains(&dist.version))
        {
            if !satisfied.iter().any(|s| s.name == req.name.to_string()) {
                satisfied.push(Installed {
                    name: req.name.to_string(),
                    version: dist.version.to_string(),
                    path: site_packages.clone(),
                });
            }
            continue;
        }
        if let Some(package) = lock.and_then(|l| l.get(req.name.as_ref())) {
            let version =
                Version::from_str(&package.version).map_err(|e| PkgError::BadResponse {
                    url: "pyodide-lock.json".into(),
                    message: format!("{}: {e}", package.name),
                })?;
            if spec.is_none_or(|s| s.contains(&version)) {
                from_lock.insert(req.name.clone(), version);
                lock_names.push(package.name.clone());
                continue;
            }
            if !package.is_pure() {
                return Err(PkgError::NotFound(format!(
                    "Pyodide provides {} {version}, which doesn't match {req} (packages with \
                     compiled code only come from Pyodide's distribution)",
                    req.name
                )));
            }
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
        let ranked = ranked(candidates, spec);
        if ranked.is_empty() {
            return Err(PkgError::NotFound(format!(
                "no pure-Python wheel of {} matches {req} for Python {python}",
                req.name
            )));
        }
        let extras: Vec<ExtraName> = req.extras.clone();
        // The newest release whose compiled dependencies Pyodide can provide (their versions are
        // fixed by the lock, so an older release is the only way round a mismatch).
        let mut skipped = Vec::new();
        let mut picked = None;
        for candidate in ranked.into_iter().take(MAX_RELEASES_TRIED) {
            let wheel = fetch.get_at_most(
                &candidate.url,
                "application/octet-stream",
                crate::archive_limit(vfs),
            )?;
            if hex(&Sha256::digest(&wheel)) != candidate.sha256 {
                return Err(PkgError::Integrity { url: candidate.url });
            }
            let requires = wheel_requirements(&wheel, &candidate.filename)?;
            if let Some(reason) = lock.and_then(|l| compiled_mismatch(l, &requires, env, &extras)) {
                skipped.push(format!("{} {} {reason}", req.name, candidate.version));
                continue;
            }
            picked = Some((candidate, wheel, requires));
            break;
        }
        let Some((candidate, wheel, requires)) = picked else {
            return Err(PkgError::NotFound(format!(
                "no release of {} works with Pyodide's packages: {}",
                req.name,
                skipped.join("; ")
            )));
        };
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

    let pyodide: Vec<LockPackage> = match lock {
        Some(lock) if !lock_names.is_empty() => lock
            .closure(lock_names.iter().map(String::as_str))?
            .into_iter()
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    for package in &pyodide {
        if let Ok(name) = PackageName::from_str(&package.name)
            && let Some(c) = chosen.get(&name)
        {
            return Err(PkgError::Conflict(format!(
                "{} {} from the index was chosen, but Pyodide's packages need their own {} {}",
                package.name, c.candidate.version, package.name, package.version
            )));
        }
    }

    let mut installed = Vec::with_capacity(order.len());
    for name in order {
        let Some(c) = chosen.remove(&name) else {
            continue;
        };
        // Another version's metadata would make it look installed twice.
        if let Some(old) = present.get(&name) {
            let dir = format!("{site_packages}/{}", old.dir);
            if vfs.exists(&dir) {
                vfs.remove_all(&dir)?;
            }
        }
        unpack(vfs, &site_packages, &c.candidate.filename, &c.wheel)?;
        installed.push(Installed {
            name: name.to_string(),
            version: c.candidate.version.to_string(),
            path: site_packages.clone(),
        });
    }
    Ok(PythonInstall {
        wheels: installed,
        satisfied,
        pyodide,
    })
}

/// A wheel installed in site-packages: its version and its `*.dist-info` directory.
struct Dist {
    version: Version,
    dir: String,
}

/// The wheels in `site_packages`, from their `<name>-<version>.dist-info` directories.
fn installed_dists(vfs: &Vfs, site_packages: &str) -> HashMap<PackageName, Dist> {
    let Ok(entries) = vfs.read_dir(site_packages) else {
        return HashMap::new();
    };
    entries
        .into_iter()
        .filter_map(|e| {
            let stem = e.name.strip_suffix(".dist-info")?;
            let (name, version) = stem.split_once('-')?;
            Some((
                PackageName::from_str(name).ok()?,
                Dist {
                    version: Version::from_str(version).ok()?,
                    dir: e.name.clone(),
                },
            ))
        })
        .collect()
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
        // The sandbox's quota first: nothing is read into host memory that it couldn't store.
        vfs.ensure_room(&dest, file.size())?;
        let size = file.size();
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        file.by_ref()
            .take(size)
            .read_to_end(&mut bytes)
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
    fn ranks_matching_releases_newest_first() {
        let c = |v: &str| Candidate {
            version: Version::from_str(v).unwrap(),
            filename: String::new(),
            url: String::new(),
            sha256: String::new(),
        };
        let all = || vec![c("1.0"), c("2.0"), c("3.0b1")];
        let versions = |spec: Option<&VersionSpecifiers>| -> Vec<String> {
            ranked(all(), spec)
                .iter()
                .map(|c| c.version.to_string())
                .collect()
        };
        assert_eq!(versions(None), ["2.0", "1.0"]);
        let lt2 = VersionSpecifiers::from_str("<2").unwrap();
        assert_eq!(versions(Some(&lt2)), ["1.0"]);
        let pre = VersionSpecifiers::from_str(">=3.0b1").unwrap();
        assert_eq!(versions(Some(&pre)), ["3.0b1"]);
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
