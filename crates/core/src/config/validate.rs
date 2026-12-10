//! Semantic checks that the type system can't express. Checks run in a fixed order so the
//! first reported error is deterministic.

use std::collections::BTreeSet;

use super::{
    Backend, CacheMode, Config, ConfigError, ErrorCode, IsolationLevel, IsolationMode, NetworkMode,
};

pub(super) fn validate(config: &Config) -> Result<(), ConfigError> {
    runtimes(config)?;
    fs(config)?;
    network(config)?;
    packages(config)?;
    limits(config)?;
    isolation(config)?;
    env(config)?;
    Ok(())
}

fn invalid(path: impl Into<String>, message: impl Into<String>) -> ConfigError {
    ConfigError::new(ErrorCode::InvalidValue, path, message)
}

fn conflict(path: impl Into<String>, message: impl Into<String>) -> ConfigError {
    ConfigError::new(ErrorCode::Conflict, path, message)
}

fn runtimes(c: &Config) -> Result<(), ConfigError> {
    let r = &c.runtimes;
    if !r.python.enabled && !r.javascript.enabled {
        return Err(conflict("runtimes", "at least one runtime must be enabled"));
    }
    if !r.python.enabled && !r.python.preload.is_empty() {
        return Err(conflict(
            "runtimes.python.preload",
            "packages can't be preloaded while Python is disabled",
        ));
    }
    for (i, name) in r.python.preload.iter().enumerate() {
        if !is_package_name(name) {
            return Err(invalid(
                format!("runtimes.python.preload[{i}]"),
                format!("`{name}` is not a valid package name"),
            ));
        }
    }
    Ok(())
}

fn fs(c: &Config) -> Result<(), ConfigError> {
    let f = &c.fs;
    if f.max_bytes == 0 {
        return Err(invalid("fs.max_bytes", "must be greater than 0"));
    }
    if f.max_files == 0 {
        return Err(invalid("fs.max_files", "must be greater than 0"));
    }
    if !is_clean_absolute(&f.cwd) {
        return Err(invalid(
            "fs.cwd",
            "must be an absolute path without `.` or `..` segments",
        ));
    }
    let mut seen = BTreeSet::new();
    for (i, mount) in f.mounts.iter().enumerate() {
        if !is_host_absolute(&mount.host_path) {
            return Err(invalid(
                format!("fs.mounts[{i}].host_path"),
                "must be an absolute host path",
            ));
        }
        if !is_clean_absolute(&mount.sandbox_path) || mount.sandbox_path == "/" {
            return Err(invalid(
                format!("fs.mounts[{i}].sandbox_path"),
                "must be an absolute path other than `/`, without `.` or `..` segments",
            ));
        }
        if !seen.insert(mount.sandbox_path.as_str()) {
            return Err(conflict(
                format!("fs.mounts[{i}].sandbox_path"),
                format!("`{}` is mounted more than once", mount.sandbox_path),
            ));
        }
    }
    Ok(())
}

fn network(c: &Config) -> Result<(), ConfigError> {
    let n = &c.network;
    if n.mode != NetworkMode::Allowlist && !n.allow.is_empty() {
        return Err(conflict(
            "network.allow",
            "network.allow is only used when network.mode is `allowlist`",
        ));
    }
    for (i, entry) in n.allow.iter().enumerate() {
        if !is_host_port(entry) {
            return Err(invalid(
                format!("network.allow[{i}]"),
                format!("`{entry}` must be `host:port`, e.g. `api.github.com:443`"),
            ));
        }
    }
    Ok(())
}

fn packages(c: &Config) -> Result<(), ConfigError> {
    let p = &c.packages;
    if p.cache_dir.is_some() && p.cache != CacheMode::Disk {
        return Err(conflict(
            "packages.cache_dir",
            "packages.cache_dir is only used when packages.cache is `disk`",
        ));
    }
    if let Some(dir) = &p.cache_dir
        && !is_host_absolute(dir)
    {
        return Err(invalid(
            "packages.cache_dir",
            "must be an absolute host path",
        ));
    }
    for (key, url) in [
        ("npm", &p.registries.npm),
        ("pypi", &p.registries.pypi),
        ("pyodide", &p.registries.pyodide),
    ] {
        if !is_registry_url(url) {
            return Err(invalid(
                format!("packages.registries.{key}"),
                "must be an https:// URL (http:// is allowed only for localhost)",
            ));
        }
    }
    Ok(())
}

fn limits(c: &Config) -> Result<(), ConfigError> {
    let l = &c.limits;
    for (key, value) in [
        ("timeout_s", l.timeout_s),
        ("memory_mb", l.memory_mb),
        ("output_bytes", l.output_bytes),
        ("max_concurrent_execs", u64::from(l.max_concurrent_execs)),
    ] {
        if value == 0 {
            return Err(invalid(format!("limits.{key}"), "must be greater than 0"));
        }
    }
    Ok(())
}

fn isolation(c: &Config) -> Result<(), ConfigError> {
    let i = &c.isolation;
    let provided = match i.mode {
        IsolationMode::Auto => IsolationLevel::Locked,
        IsolationMode::Process => IsolationLevel::Process,
        IsolationMode::InProcess => IsolationLevel::InProcess,
    };
    // Levels are ordered strongest first, so "greater" means weaker.
    if provided > i.minimum {
        return Err(conflict(
            "isolation.minimum",
            format!(
                "isolation.mode `{}` is weaker than isolation.minimum `{}`; set isolation.minimum to `{}` to accept it",
                level_name(provided),
                level_name(i.minimum),
                level_name(provided),
            ),
        ));
    }
    if i.backend == Backend::Native && i.mode == IsolationMode::InProcess {
        return Err(conflict(
            "isolation.backend",
            "the native backend can't run in-process",
        ));
    }
    Ok(())
}

fn env(c: &Config) -> Result<(), ConfigError> {
    for (key, value) in &c.env {
        if !is_env_name(key) {
            return Err(invalid(
                format!("env.{key}"),
                "names must match [A-Za-z_][A-Za-z0-9_]*",
            ));
        }
        if value.contains('\0') {
            return Err(invalid(format!("env.{key}"), "values can't contain NUL"));
        }
    }
    Ok(())
}

fn level_name(level: IsolationLevel) -> &'static str {
    match level {
        IsolationLevel::Locked => "locked",
        IsolationLevel::Process => "process",
        IsolationLevel::InProcess => "in_process",
    }
}

/// A sandbox path: starts with `/`, no empty, `.` or `..` segments, no NUL.
fn is_clean_absolute(path: &str) -> bool {
    if path == "/" {
        return true;
    }
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    !path.contains('\0')
        && rest
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
}

/// A host path that is absolute on any OS, checked the same way everywhere so results don't
/// depend on the machine running the check: `/…` or `C:\…` / `C:/…`.
fn is_host_absolute(path: &str) -> bool {
    if path.contains('\0') {
        return false;
    }
    if path.starts_with('/') {
        return true;
    }
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn is_host_port(entry: &str) -> bool {
    let Some((host, port)) = entry.rsplit_once(':') else {
        return false;
    };
    let host = host.strip_prefix("*.").unwrap_or(host);
    let port_ok = port.parse::<u16>().is_ok_and(|p| p > 0);
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    port_ok && host_ok
}

fn is_registry_url(url: &str) -> bool {
    if url.starts_with("https://") && url.len() > "https://".len() {
        return true;
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split(['/', ':']).next().unwrap_or("");
    let host = if rest.starts_with("[::1]") {
        "[::1]"
    } else {
        host
    };
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 214
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_absolute_paths() {
        for ok in ["/", "/workspace", "/a/b-c/d.txt"] {
            assert!(is_clean_absolute(ok), "{ok}");
        }
        for bad in ["", "workspace", "/a/../b", "/a/./b", "/a//b", "/a/", "/a\0"] {
            assert!(!is_clean_absolute(bad), "{bad:?}");
        }
    }

    #[test]
    fn host_absolute_paths_are_platform_independent() {
        for ok in ["/data", "C:\\data", "d:/data"] {
            assert!(is_host_absolute(ok), "{ok}");
        }
        for bad in ["data", "C:data", "\\\\server", ""] {
            assert!(!is_host_absolute(bad), "{bad}");
        }
    }

    #[test]
    fn host_port_entries() {
        for ok in ["api.github.com:443", "*.github.com:443", "localhost:8080"] {
            assert!(is_host_port(ok), "{ok}");
        }
        for bad in [
            "api.github.com",
            ":443",
            "a.com:0",
            "a.com:70000",
            "-a.com:1",
            "a..com:1",
            "*.:1",
        ] {
            assert!(!is_host_port(bad), "{bad}");
        }
    }

    #[test]
    fn registry_urls() {
        for ok in [
            "https://registry.npmjs.org",
            "http://localhost:4873",
            "http://127.0.0.1/simple",
            "http://[::1]:9000",
        ] {
            assert!(is_registry_url(ok), "{ok}");
        }
        for bad in [
            "http://registry.npmjs.org",
            "https://",
            "ftp://x",
            "http://localhost.evil.com",
        ] {
            assert!(!is_registry_url(bad), "{bad}");
        }
    }

    #[test]
    fn env_and_package_names() {
        assert!(is_env_name("_A1"));
        assert!(!is_env_name("1A"));
        assert!(!is_env_name("A-B"));
        assert!(is_package_name("scikit-learn"));
        assert!(!is_package_name("a b"));
        assert!(!is_package_name(""));
    }
}
