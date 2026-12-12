//! npm: resolve packages from a registry and unpack them into `<prefix>/node_modules`.
//!
//! The layout is npm's hoisted one: a package goes to the top-level `node_modules` unless a
//! different version is already visible from where it's needed, in which case it's nested under
//! the package that needs it. Install scripts are never run. `optionalDependencies` are installed
//! as npm installs them: those whose `os`, `cpu` and `libc` fit the sandbox (Linux, x64, glibc),
//! skipped when they don't fit or can't be resolved. Most are native binaries, which then fail
//! with the sandbox's own error when run rather than "package not found". `peerDependencies`
//! aren't installed.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Read;

use base64::Engine as _;
use nodejs_semver::{Range, Version};
use serde::Deserialize;
use sha2::{Digest, Sha512};
use trapezium_vfs::Vfs;

use crate::{Fetch, Installed, PkgError, confined_join, write_file};

/// The public npm registry.
pub const NPMJS: &str = "https://registry.npmjs.org/";

/// Largest unpacked size accepted for one package.
const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct Packument {
    #[serde(default, rename = "dist-tags")]
    dist_tags: HashMap<String, String>,
    #[serde(default)]
    versions: HashMap<String, Manifest>,
}

#[derive(Clone, Debug, Deserialize)]
struct Manifest {
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "optionalDependencies")]
    optional_dependencies: BTreeMap<String, String>,
    #[serde(default)]
    os: Vec<String>,
    #[serde(default)]
    cpu: Vec<String>,
    #[serde(default)]
    libc: Vec<String>,
    dist: Dist,
}

/// The platform guest code sees (`process.platform`, `process.arch`), which optional
/// dependencies are matched against.
const PLATFORM: (&str, &str, &str) = ("linux", "x64", "glibc");

impl Manifest {
    /// Whether the package fits the sandbox's platform: each of `os`, `cpu` and `libc` is empty,
    /// names it, or excludes others only (`!darwin`).
    fn fits_platform(&self) -> bool {
        let (os, cpu, libc) = PLATFORM;
        fits(&self.os, os) && fits(&self.cpu, cpu) && fits(&self.libc, libc)
    }
}

fn fits(list: &[String], value: &str) -> bool {
    if list.iter().any(|v| v.strip_prefix('!') == Some(value)) {
        return false;
    }
    let allowed: Vec<&String> = list.iter().filter(|v| !v.starts_with('!')).collect();
    allowed.is_empty() || allowed.iter().any(|v| *v == value)
}

#[derive(Clone, Debug, Deserialize)]
struct Dist {
    tarball: String,
    integrity: Option<String>,
}

/// A request like `zod`, `zod@^3`, `@scope/name@1.2.3` or `lodash@latest`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Spec {
    name: String,
    /// A semver range or a dist-tag. Empty means `latest`.
    want: String,
}

fn parse_spec(spec: &str) -> Result<Spec, PkgError> {
    let (name, want) = match spec.rfind('@') {
        Some(i) if i > 0 => (&spec[..i], &spec[i + 1..]),
        _ => (spec, ""),
    };
    let valid = !name.is_empty()
        && name.len() <= 214
        && name
            .trim_start_matches('@')
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && name.matches('/').count() == usize::from(name.starts_with('@'))
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@/-._~".contains(c));
    if !valid {
        return Err(PkgError::InvalidSpec {
            spec: spec.to_owned(),
            message: "not a valid npm package name".into(),
        });
    }
    Ok(Spec {
        name: name.to_owned(),
        want: want.to_owned(),
    })
}

struct Resolver<'a> {
    fetch: &'a dyn Fetch,
    registry: String,
    packuments: HashMap<String, Packument>,
}

impl Resolver<'_> {
    fn packument(&mut self, name: &str) -> Result<&Packument, PkgError> {
        if !self.packuments.contains_key(name) {
            // Scoped names keep the `@` and encode the `/`.
            let url = format!("{}{}", self.registry, name.replace('/', "%2f"));
            let body = self
                .fetch
                .get_at_most(&url, "application/json", crate::MAX_METADATA)?;
            let packument: Packument =
                serde_json::from_slice(&body).map_err(|e| PkgError::BadResponse {
                    url,
                    message: e.to_string(),
                })?;
            self.packuments.insert(name.to_owned(), packument);
        }
        self.packuments
            .get(name)
            .ok_or_else(|| PkgError::NotFound(name.to_owned()))
    }

    /// The highest version of `spec.name` that satisfies `spec.want`.
    fn pick(&mut self, spec: &Spec) -> Result<(Version, Manifest), PkgError> {
        let packument = self.packument(&spec.name)?;
        let want = if spec.want.is_empty() {
            "latest"
        } else {
            &spec.want
        };
        let not_found =
            || PkgError::NotFound(format!("no version of {} matches {want:?}", spec.name));
        let version = if let Some(tagged) = packument.dist_tags.get(want) {
            Version::parse(tagged).map_err(|_| not_found())?
        } else {
            let range = Range::parse(want).map_err(|e| PkgError::InvalidSpec {
                spec: format!("{}@{want}", spec.name),
                message: e.to_string(),
            })?;
            packument
                .versions
                .keys()
                .filter_map(|v| Version::parse(v).ok())
                .filter(|v| range.satisfies(v))
                .max()
                .ok_or_else(not_found)?
        };
        let manifest = packument
            .versions
            .get(&version.to_string())
            .cloned()
            .ok_or_else(not_found)?;
        Ok((version, manifest))
    }
}

/// Whether `version` satisfies what `spec` asks for (a tag matches only its exact version).
fn satisfies(resolver: &mut Resolver<'_>, spec: &Spec, version: &Version) -> bool {
    match Range::parse(if spec.want.is_empty() {
        "*"
    } else {
        &spec.want
    }) {
        Ok(range) => range.satisfies(version),
        Err(_) => resolver
            .packument(&spec.name)
            .ok()
            .and_then(|p| p.dist_tags.get(&spec.want))
            .is_some_and(|v| *v == version.to_string()),
    }
}

/// The `node_modules` directories Node searches from package directory `dir`, nearest first,
/// stopping at `<prefix>/node_modules`.
fn lookup_chain(dir: &str, top: &str) -> Vec<String> {
    let mut chain = vec![format!("{dir}/node_modules")];
    let mut cur = dir;
    // Each step strips `/node_modules/<name>` (or `/node_modules/@scope/<name>`).
    while chain.last().map(String::as_str) != Some(top) {
        let Some(i) = cur.rfind("/node_modules/") else {
            chain.push(top.to_owned());
            break;
        };
        cur = &cur[..i];
        chain.push(format!("{cur}/node_modules"));
    }
    chain
}

/// Install `specs` (and their dependencies) into `<prefix>/node_modules`. Returns the packages
/// written; see [`install_detailed`].
///
/// # Errors
///
/// Unknown packages or versions, registry or network failures, integrity failures and bad archives.
pub fn install(
    vfs: &mut Vfs,
    fetch: &dyn Fetch,
    registry: &str,
    prefix: &str,
    specs: &[&str],
) -> Result<Vec<Installed>, PkgError> {
    install_detailed(vfs, fetch, registry, prefix, specs).map(|done| done.installed)
}

/// What [`install_detailed`] did.
#[derive(Debug, Default)]
pub struct NpmInstall {
    /// Packages written (replacing other versions at their place).
    pub installed: Vec<Installed>,
    /// Requested packages already installed at the top in a matching version (left alone).
    pub satisfied: Vec<Installed>,
}

/// Install `specs` (and their dependencies) into `<prefix>/node_modules`. A package already
/// installed where Node would find it, in a version the request accepts, is left alone, as npm
/// does; otherwise the package is written, replacing what was there.
///
/// # Errors
///
/// As [`install`].
#[allow(clippy::too_many_lines)]
pub fn install_detailed(
    vfs: &mut Vfs,
    fetch: &dyn Fetch,
    registry: &str,
    prefix: &str,
    specs: &[&str],
) -> Result<NpmInstall, PkgError> {
    let prefix = trapezium_vfs::normalize(prefix)?;
    let top = format!("{}/node_modules", prefix.trim_end_matches('/'));
    let mut resolver = Resolver {
        fetch,
        registry: format!("{}/", registry.trim_end_matches('/')),
        packuments: HashMap::new(),
    };
    // Install directory -> (name, version, manifest).
    let mut placed: BTreeMap<String, (String, Version, Manifest)> = BTreeMap::new();
    // (spec, directory of the package that needs it, whether it's optional; `None` for a
    // top-level request).
    let mut queue: VecDeque<(Spec, Option<String>, bool)> = specs
        .iter()
        .map(|s| parse_spec(s).map(|spec| (spec, None, false)))
        .collect::<Result<_, _>>()?;

    let mut satisfied: Vec<Installed> = Vec::new();
    while let Some((spec, needed_by, optional)) = queue.pop_front() {
        let target = match &needed_by {
            // Top-level requests go to the top and win over anything there, unless what is
            // there already satisfies them.
            None => {
                let target = format!("{top}/{}", spec.name);
                if !placed.contains_key(&target)
                    && let Some(version) = installed_version(vfs, &target)
                    && satisfies(&mut resolver, &spec, &version)
                {
                    if !satisfied.iter().any(|s| s.path == target) {
                        satisfied.push(Installed {
                            name: spec.name.clone(),
                            version: version.to_string(),
                            path: target,
                        });
                    }
                    continue;
                }
                target
            }
            Some(dir) => {
                let chain = lookup_chain(dir, &top);
                let visible = chain
                    .iter()
                    .map(|nm| format!("{nm}/{}", spec.name))
                    .find_map(|path| {
                        let version = match placed.get(&path) {
                            Some((_, v, _)) => Some(v.clone()),
                            None => installed_version(vfs, &path),
                        };
                        version.map(|v| (path, v))
                    });
                match visible {
                    Some((_, version)) => {
                        if satisfies(&mut resolver, &spec, &version) {
                            continue;
                        }
                        // A different version is visible: nest under the package that needs it.
                        format!("{dir}/node_modules/{}", spec.name)
                    }
                    None => format!("{top}/{}", spec.name),
                }
            }
        };
        if let Some((_, existing, _)) = placed.get(&target) {
            if needed_by.is_none() && !satisfies(&mut resolver, &spec, &existing.clone()) {
                return Err(PkgError::Conflict(format!(
                    "{} is requested twice with incompatible versions",
                    spec.name
                )));
            }
            continue;
        }
        let (version, manifest) = match resolver.pick(&spec) {
            Ok(picked) => picked,
            // An optional dependency that can't be resolved (unpublished, no matching version, a
            // spec we don't take) is left out, as npm leaves it out.
            Err(
                PkgError::NotFound(_)
                | PkgError::Fetch { .. }
                | PkgError::BadResponse { .. }
                | PkgError::InvalidSpec { .. },
            ) if optional => continue,
            Err(e) => return Err(e),
        };
        if optional && !manifest.fits_platform() {
            continue;
        }
        for (deps, optional) in [
            (&manifest.dependencies, false),
            (&manifest.optional_dependencies, true),
        ] {
            for (name, want) in deps {
                // Listed in both: optional wins, as in npm.
                if !optional && manifest.optional_dependencies.contains_key(name) {
                    continue;
                }
                queue.push_back((
                    Spec {
                        name: name.clone(),
                        want: want.clone(),
                    },
                    Some(target.clone()),
                    optional,
                ));
            }
        }
        placed.insert(target, (spec.name, version, manifest));
    }

    let mut installed = Vec::with_capacity(placed.len());
    for (dir, (name, version, manifest)) in placed {
        let tarball = fetch.get_at_most(
            &manifest.dist.tarball,
            "application/octet-stream",
            crate::archive_limit(vfs),
        )?;
        verify_integrity(&manifest.dist, &tarball)?;
        if vfs.exists(&dir) {
            vfs.remove_all(&dir)?;
        }
        vfs.create_dir_all(&dir)?;
        unpack(vfs, &dir, &name, &tarball)?;
        link_bins(vfs, &dir, &name)?;
        installed.push(Installed {
            name,
            version: version.to_string(),
            path: dir,
        });
    }
    Ok(NpmInstall {
        installed,
        satisfied,
    })
}

/// Write the package's commands (`bin` in its `package.json`) to `node_modules/.bin`, where npm
/// links them and where `npx` and `npm run` find them. The VFS has no links, so each command is a
/// small shell script that runs its target with `node`. A name that isn't a plain file name, or a
/// target outside the package, is skipped.
fn link_bins(vfs: &mut Vfs, dir: &str, name: &str) -> Result<(), PkgError> {
    let Ok(manifest) = vfs.read(&format!("{dir}/package.json")) else {
        return Ok(());
    };
    let json: serde_json::Value = serde_json::from_slice(&manifest).unwrap_or_default();
    let bins: Vec<(String, String)> = match json.get("bin") {
        Some(serde_json::Value::String(target)) => {
            let command = name.rsplit('/').next().unwrap_or(name);
            vec![(command.to_owned(), target.clone())]
        }
        Some(serde_json::Value::Object(map)) => map
            .iter()
            .filter_map(|(command, target)| Some((command.clone(), target.as_str()?.to_owned())))
            .collect(),
        _ => Vec::new(),
    };
    let Some(node_modules) = dir.strip_suffix(&format!("/{name}")) else {
        return Ok(());
    };
    for (command, target) in bins {
        let plain = !command.is_empty()
            && command.len() <= 255
            && command != "."
            && command != ".."
            && !command.contains(['/', '\\', '\0']);
        let Ok(target) = confined_join(dir, &target, name) else {
            continue;
        };
        if plain {
            let shim = format!("#!/bin/sh\nnode {} \"$@\"\n", shell_quote(&target));
            write_file(
                vfs,
                &format!("{node_modules}/.bin/{command}"),
                shim.into_bytes(),
            )?;
        }
    }
    Ok(())
}

/// `s` as one shell word.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The version in `<dir>/package.json`, if a package is installed there.
fn installed_version(vfs: &Vfs, dir: &str) -> Option<Version> {
    let manifest = vfs.read(&format!("{dir}/package.json")).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&manifest).ok()?;
    json.get("version")?.as_str()?.parse().ok()
}

/// Check the tarball against the registry's SHA-512 subresource integrity. Packages without one
/// (only a SHA-1 `shasum`) are refused.
fn verify_integrity(dist: &Dist, bytes: &[u8]) -> Result<(), PkgError> {
    let digest = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes));
    let matches = dist.integrity.as_deref().is_some_and(|sri| {
        sri.split_whitespace()
            .filter_map(|h| h.strip_prefix("sha512-"))
            .any(|h| h == digest)
    });
    if matches {
        Ok(())
    } else {
        Err(PkgError::Integrity {
            url: dist.tarball.clone(),
        })
    }
}

/// Unpack a gzipped npm tarball into `dir`, dropping the first path component (`package/`).
/// Only regular files and directories are written; links and devices are skipped.
fn unpack(vfs: &mut Vfs, dir: &str, name: &str, tarball: &[u8]) -> Result<(), PkgError> {
    let bad = |message: String| PkgError::Archive {
        name: name.to_owned(),
        message,
    };
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let mut total = 0u64;
    for entry in archive.entries().map_err(|e| bad(e.to_string()))? {
        let mut entry = entry.map_err(|e| bad(e.to_string()))?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        let path = entry.path().map_err(|e| bad(e.to_string()))?;
        let path = path.to_string_lossy().into_owned();
        let Some((_, rest)) = path.split_once('/') else {
            continue;
        };
        if rest.trim_matches('/').is_empty() {
            continue;
        }
        let dest = confined_join(dir, rest, name)?;
        if kind.is_dir() {
            vfs.create_dir_all(&dest)?;
            continue;
        }
        total += entry.size();
        if total > MAX_UNPACKED {
            return Err(bad("unpacks to more than 1 GiB".into()));
        }
        // The sandbox's quota first: nothing is read into host memory that it couldn't store.
        let size = entry.size();
        vfs.ensure_room(&dest, size)?;
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        entry
            .by_ref()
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
    fn shell_quotes_any_path() {
        assert_eq!(shell_quote("/w/a b/c.js"), "'/w/a b/c.js'");
        assert_eq!(shell_quote("/w/it's $x"), "'/w/it'\\''s $x'");
    }

    #[test]
    fn platform_lists_match_as_npm_matches_them() {
        let list = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(fits(&list(&[]), "linux"));
        assert!(fits(&list(&["linux", "darwin"]), "linux"));
        assert!(!fits(&list(&["darwin"]), "linux"));
        assert!(fits(&list(&["!win32"]), "linux"));
        assert!(!fits(&list(&["!linux"]), "linux"));
        assert!(!fits(&list(&["linux", "!linux"]), "linux"));
    }

    #[test]
    fn parses_specs() {
        let spec = |name: &str, want: &str| Spec {
            name: name.into(),
            want: want.into(),
        };
        assert_eq!(parse_spec("zod").unwrap(), spec("zod", ""));
        assert_eq!(parse_spec("zod@^3").unwrap(), spec("zod", "^3"));
        assert_eq!(parse_spec("@s/n@1.2.3").unwrap(), spec("@s/n", "1.2.3"));
        assert_eq!(parse_spec("@s/n").unwrap(), spec("@s/n", ""));
        for bad in ["", "@s", "a/b", "@s/../x", "../x", "a b", "@/x"] {
            assert!(parse_spec(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn lookup_chain_walks_up_to_the_top() {
        let top = "/w/node_modules";
        assert_eq!(
            lookup_chain("/w/node_modules/a", top),
            vec!["/w/node_modules/a/node_modules", "/w/node_modules"]
        );
        assert_eq!(
            lookup_chain("/w/node_modules/@s/a/node_modules/b", top),
            vec![
                "/w/node_modules/@s/a/node_modules/b/node_modules",
                "/w/node_modules/@s/a/node_modules",
                "/w/node_modules"
            ]
        );
    }
}
