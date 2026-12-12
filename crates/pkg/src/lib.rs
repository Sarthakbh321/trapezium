//! Package installers: npm packages, PyPI wheels and Pyodide's packages, resolved and fetched on the host and written
//! into the virtual filesystem.
//!
//! Security rules (see the security model):
//! - Install scripts never run. npm `scripts` are ignored and only prebuilt wheels are accepted.
//! - Every artifact is verified against the hash its registry published before it's unpacked.
//! - Archive entries are confined to the package directory: absolute paths, `..` and links are refused.
//!
//! Networking goes through [`Fetch`], so tests can serve fixtures and the sandbox can apply its
//! network policy.

pub mod addr;
pub mod npm;
pub mod pyodide;
pub mod pypi;

use trapezium_vfs::VfsError;

/// Errors from installing packages.
#[derive(Debug, thiserror::Error)]
pub enum PkgError {
    /// A request failed (connection, TLS, or a non-success status).
    #[error("fetching {url}: {message}")]
    Fetch { url: String, message: String },
    /// The registry's response wasn't what the protocol promises.
    #[error("bad response from {url}: {message}")]
    BadResponse { url: String, message: String },
    /// A requested package, or a version that satisfies the request, doesn't exist.
    #[error("{0}")]
    NotFound(String),
    /// The package exists, but none of its wheels is pure Python (so none runs in Pyodide) for the
    /// requested version.
    #[error("{0}")]
    NoCompatibleWheel(String),
    /// A requirement couldn't be parsed.
    #[error("invalid requirement {spec:?}: {message}")]
    InvalidSpec { spec: String, message: String },
    /// Two packages need versions of a dependency that can't both be installed.
    #[error("{0}")]
    Conflict(String),
    /// The artifact's hash doesn't match the one the registry published.
    #[error("integrity check failed for {url}")]
    Integrity { url: String },
    /// The archive is malformed or tries to write outside its package.
    #[error("bad archive {name}: {message}")]
    Archive { name: String, message: String },
    /// Writing to the VFS failed.
    #[error(transparent)]
    Vfs(#[from] VfsError),
}

/// Something that can GET a URL. Implemented over HTTP by [`HttpFetch`].
pub trait Fetch {
    /// The response body of a successful (2xx) `GET url` with the given `Accept` header.
    ///
    /// # Errors
    ///
    /// [`PkgError::Fetch`] on any failure, including a non-2xx status.
    fn get(&self, url: &str, accept: &str) -> Result<Vec<u8>, PkgError>;

    /// [`Fetch::get`], refusing a body larger than `limit` bytes. [`HttpFetch`] stops reading at
    /// the limit, so a larger body never sits in memory; this default checks afterwards.
    ///
    /// # Errors
    ///
    /// As [`Fetch::get`], and [`PkgError::Fetch`] for a body over `limit`.
    fn get_at_most(&self, url: &str, accept: &str, limit: u64) -> Result<Vec<u8>, PkgError> {
        let body = self.get(url, accept)?;
        if body.len() as u64 > limit {
            return Err(too_large(url, limit));
        }
        Ok(body)
    }
}

fn too_large(url: &str, limit: u64) -> PkgError {
    PkgError::Fetch {
        url: url.to_owned(),
        message: format!("the response is larger than {limit} bytes"),
    }
}

/// Largest single response accepted at all.
const MAX_RESPONSE: u64 = 512 * 1024 * 1024;
/// Largest metadata response: an npm package document or a PyPI index page. The biggest real
/// ones are tens of MB (`next`'s full npm document was about 30 MB in December 2026); this cap
/// keeps a hostile registry from making the host hold more.
pub(crate) const MAX_METADATA: u64 = 128 * 1024 * 1024;

/// The most an archive download for `vfs` may be: what the sandbox can still store (an archive
/// is rarely bigger than its contents; 1 MiB of slack covers the rest), and never more than
/// [`MAX_RESPONSE`]. A hostile registry can't make the host download what the sandbox couldn't keep.
pub(crate) fn archive_limit(vfs: &trapezium_vfs::Vfs) -> u64 {
    vfs.free_bytes()
        .saturating_add(1024 * 1024)
        .min(MAX_RESPONSE)
}

/// [`Fetch`] over HTTP(S), with rustls (aws-lc-rs) and the Mozilla root certificates.
///
/// Names are resolved here and only addresses that aren't [special](addr::is_special) are
/// connected to, on every redirect hop: URLs in registry metadata (an npm `dist.tarball`, a
/// simple-index link) come from whoever runs the registry, and mustn't turn the host into a client
/// of its own network. The registries it's built [trusting](Self::trusting) are exempt (a
/// fixture registry on loopback, a private mirror). No proxy from the environment: a proxy would
/// resolve names where they can't be checked.
#[derive(Debug)]
pub struct HttpFetch {
    agent: ureq::Agent,
}

impl Default for HttpFetch {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpFetch {
    /// Trusts no registry with a special address.
    #[must_use]
    pub fn new() -> Self {
        Self::trusting(std::iter::empty::<&str>())
    }

    /// Lets the host and port of each registry URL resolve to special addresses.
    #[must_use]
    pub fn trusting<'a>(registries: impl IntoIterator<Item = &'a str>) -> Self {
        let trusted = registries
            .into_iter()
            .filter_map(|r| url::Url::parse(r).ok())
            .filter_map(|u| Some((host_key(u.host_str()?), u.port_or_known_default()?)))
            .collect();
        let config = ureq::Agent::config_builder()
            .user_agent(concat!("trapezium/", env!("CARGO_PKG_VERSION")))
            .proxy(None)
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::new(),
            CheckedResolver { trusted },
        );
        Self { agent }
    }
}

fn host_key(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Resolves on the host and keeps only addresses that aren't special, except for trusted
/// registries, so a download can't go anywhere that wasn't checked.
#[derive(Debug)]
struct CheckedResolver {
    trusted: Vec<(String, u16)>,
}

impl ureq::unversioned::resolver::Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let all = ureq::unversioned::resolver::DefaultResolver::default()
            .resolve(uri, config, timeout)?;
        let host = host_key(uri.host().unwrap_or_default());
        let port = uri.port_u16().unwrap_or_else(|| match uri.scheme_str() {
            Some("https") => 443,
            _ => 80,
        });
        if self.trusted.iter().any(|(h, p)| *h == host && *p == port) {
            return Ok(all);
        }
        let mut kept = self.empty();
        for addr in all.iter().copied().filter(|a| !addr::is_special(a.ip())) {
            kept.push(addr);
        }
        if kept.is_empty() {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{host} resolves only to private or special addresses, which only a \
                     configured registry may use"
                ),
            )));
        }
        Ok(kept)
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str, accept: &str) -> Result<Vec<u8>, PkgError> {
        self.get_at_most(url, accept, MAX_RESPONSE)
    }

    fn get_at_most(&self, url: &str, accept: &str, limit: u64) -> Result<Vec<u8>, PkgError> {
        let fail = |message: String| PkgError::Fetch {
            url: url.to_owned(),
            message,
        };
        let mut response = self
            .agent
            .get(url)
            .header("Accept", accept)
            .call()
            .map_err(|e| fail(e.to_string()))?;
        response
            .body_mut()
            .with_config()
            .limit(limit.min(MAX_RESPONSE))
            .read_to_vec()
            .map_err(|e| fail(e.to_string()))
    }
}

/// Join an archive entry's relative path onto `base`, refusing anything that would escape it:
/// absolute paths, `..`, empty or NUL-containing components and backslashes.
pub(crate) fn confined_join(base: &str, entry: &str, archive: &str) -> Result<String, PkgError> {
    let bad = || PkgError::Archive {
        name: archive.to_owned(),
        message: format!("refusing entry path {entry:?}"),
    };
    if entry.starts_with('/') || entry.contains('\\') || entry.contains('\0') {
        return Err(bad());
    }
    let mut out = base.trim_end_matches('/').to_owned();
    for part in entry.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(bad()),
            name => {
                out.push('/');
                out.push_str(name);
            }
        }
    }
    if out.len() <= base.trim_end_matches('/').len() {
        return Err(bad());
    }
    Ok(out)
}

/// Lowercase hex of `bytes`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Write `bytes` to `path`, creating its parent directories.
pub(crate) fn write_file(
    vfs: &mut trapezium_vfs::Vfs,
    path: &str,
    bytes: Vec<u8>,
) -> Result<(), PkgError> {
    if let Some((dir, _)) = path.rsplit_once('/') {
        vfs.create_dir_all(if dir.is_empty() { "/" } else { dir })?;
    }
    vfs.write(path, bytes)?;
    Ok(())
}

/// One installed package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    /// Where it was unpacked (npm: the package directory; PyPI: the site-packages directory).
    pub path: String,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn confines_archive_paths() {
        assert_eq!(confined_join("/a", "b/./c", "x").unwrap(), "/a/b/c");
        for bad in ["../x", "b/../../x", "/etc/passwd", "a\\b", "", ".", "a\0"] {
            assert!(confined_join("/a", bad, "x").is_err(), "{bad:?}");
        }
    }
}
