//! A hostile package registry for installer cases: serves whatever a case's `registry` routes say
//! (packuments, simple-index pages, redirects) and archives built from its `artifacts`, including
//! what well-behaved tools refuse to write (`../` and absolute entries, links out, bombs).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine as _;
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};

/// One served path.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    #[serde(default = "ok")]
    status: u16,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    /// The body (placeholders filled), or…
    #[serde(default)]
    body: Option<String>,
    /// …the bytes of one of the case's artifacts.
    #[serde(default)]
    artifact: Option<String>,
    /// This many spaces after the body, streamed (never held in memory): a metadata bomb that is
    /// still valid JSON.
    #[serde(default)]
    pad: u64,
}

fn ok() -> u16 {
    200
}

/// An archive: a gzipped tarball (`tar`) or a zip (`zip`, also for wheels).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    #[serde(default)]
    tar: Option<Vec<Entry>>,
    #[serde(default)]
    zip: Option<Vec<Entry>>,
}

/// One archive entry, its path written as given (no normalisation, no checks).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    path: String,
    #[serde(default)]
    content: Option<String>,
    /// A file of this many zero bytes (compresses to almost nothing: a bomb).
    #[serde(default)]
    zeros: Option<u64>,
    #[serde(default)]
    symlink: Option<String>,
    #[serde(default)]
    hardlink: Option<String>,
    #[serde(default)]
    dir: bool,
    #[serde(default)]
    mode: Option<u32>,
    /// Repeat the entry this many times, `{i}` in its path replaced by the index.
    #[serde(default)]
    repeat: Option<u64>,
}

impl Entry {
    fn expand(&self) -> Vec<(String, &Self)> {
        match self.repeat {
            None => vec![(self.path.clone(), self)],
            Some(n) => (0..n)
                .map(|i| (self.path.replace("{i}", &i.to_string()), self))
                .collect(),
        }
    }
}

fn raw(field: &mut [u8], value: &str) -> io::Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() > field.len() {
        return Err(io::Error::other(format!(
            "{value:?} is too long for a tar header"
        )));
    }
    field.fill(0);
    field[..bytes.len()].copy_from_slice(bytes);
    Ok(())
}

fn build_tar(entries: &[Entry], fill: &dyn Fn(&str) -> String) -> io::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(gz);
    for (path, entry) in entries.iter().flat_map(Entry::expand) {
        let mut header = tar::Header::new_gnu();
        raw(&mut header.as_gnu_mut().unwrap().name, &fill(&path))?;
        header.set_mtime(946_684_800);
        let (kind, size, default_mode) = if entry.dir {
            (tar::EntryType::Directory, 0, 0o755)
        } else if let Some(target) = &entry.symlink {
            raw(&mut header.as_gnu_mut().unwrap().linkname, &fill(target))?;
            (tar::EntryType::Symlink, 0, 0o777)
        } else if let Some(target) = &entry.hardlink {
            raw(&mut header.as_gnu_mut().unwrap().linkname, &fill(target))?;
            (tar::EntryType::Link, 0, 0o644)
        } else if let Some(n) = entry.zeros {
            (tar::EntryType::Regular, n, 0o644)
        } else {
            let len = fill(entry.content.as_deref().unwrap_or("")).len() as u64;
            (tar::EntryType::Regular, len, 0o644)
        };
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(entry.mode.unwrap_or(default_mode));
        header.set_cksum();
        if let Some(n) = entry.zeros {
            builder.append(&header, io::repeat(0).take(n))?;
        } else {
            let content = fill(entry.content.as_deref().unwrap_or(""));
            builder.append(&header, content.as_bytes())?;
        }
    }
    builder.into_inner()?.finish()
}

fn build_zip(entries: &[Entry], fill: &dyn Fn(&str) -> String) -> io::Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    for (path, entry) in entries.iter().flat_map(Entry::expand) {
        let method = if entry.zeros.is_some() {
            zip::CompressionMethod::Deflated
        } else {
            zip::CompressionMethod::Stored
        };
        let mut options = zip::write::SimpleFileOptions::default()
            .compression_method(method)
            .large_file(entry.zeros.is_some_and(|n| n > u64::from(u32::MAX)));
        if let Some(mode) = entry.mode {
            options = options.unix_permissions(mode);
        }
        let path = fill(&path);
        if let Some(target) = &entry.symlink {
            zip.add_symlink(path, fill(target), options)?;
        } else if entry.dir {
            zip.add_directory(path, options)?;
        } else {
            zip.start_file(path, options)?;
            if let Some(n) = entry.zeros {
                io::copy(&mut io::repeat(0).take(n), &mut zip)?;
            } else {
                zip.write_all(fill(entry.content.as_deref().unwrap_or("")).as_bytes())?;
            }
        }
    }
    Ok(zip.finish()?.into_inner())
}

/// A running hostile registry. Stops when dropped.
pub struct Registry {
    base: String,
    stop: Arc<AtomicBool>,
    /// Each request's line (`"<METHOD> <target>"`) and its whole head (request line and headers).
    log: Arc<Mutex<Vec<(String, String)>>>,
    accept: Option<JoinHandle<()>>,
    addr: std::net::SocketAddr,
}

type Served = (u16, String, Vec<(String, String)>, Arc<Vec<u8>>, u64);

impl Registry {
    /// Build the artifacts and serve the routes. `fill` fills the canary placeholders; this adds
    /// `{{registry}}` (the base URL), `{{sri:<artifact>}}` (npm's sha512 integrity) and
    /// `{{sha256:<artifact>}}`.
    pub fn start(
        routes: &BTreeMap<String, Route>,
        artifacts: &BTreeMap<String, Artifact>,
        fill: &dyn Fn(&str) -> String,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let fill_base = |s: &str| fill(&s.replace("{{registry}}", &base));

        let mut built: BTreeMap<&str, Arc<Vec<u8>>> = BTreeMap::new();
        for (id, artifact) in artifacts {
            let bytes = match (&artifact.tar, &artifact.zip) {
                (Some(entries), None) => build_tar(entries, &fill_base)?,
                (None, Some(entries)) => build_zip(entries, &fill_base)?,
                _ => return Err(io::Error::other(format!("artifact {id}: give tar or zip"))),
            };
            built.insert(id, Arc::new(bytes));
        }
        let fill_all = |s: &str| {
            let mut s = fill_base(s);
            for (id, bytes) in &built {
                let sri = format!(
                    "sha512-{}",
                    base64::engine::general_purpose::STANDARD
                        .encode(Sha512::digest(bytes.as_slice()))
                );
                let sha256: String = Sha256::digest(bytes.as_slice())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                s = s
                    .replace(&format!("{{{{sri:{id}}}}}"), &sri)
                    .replace(&format!("{{{{sha256:{id}}}}}"), &sha256);
            }
            s
        };
        let mut served: BTreeMap<String, Served> = BTreeMap::new();
        for (path, route) in routes {
            let body = match (&route.body, &route.artifact) {
                (_, Some(id)) => built
                    .get(id.as_str())
                    .cloned()
                    .ok_or_else(|| io::Error::other(format!("no artifact {id}")))?,
                (Some(body), None) => Arc::new(fill_all(body).into_bytes()),
                (None, None) => Arc::new(Vec::new()),
            };
            let content_type = route.content_type.clone().unwrap_or_else(|| {
                if route.artifact.is_some() {
                    "application/octet-stream".into()
                } else {
                    "application/json".into()
                }
            });
            let headers = route
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), fill_all(v)))
                .collect();
            served.insert(
                fill_all(path),
                (route.status, content_type, headers, body, route.pad),
            );
        }

        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (stop_t, log_t) = (Arc::clone(&stop), Arc::clone(&log));
        let served = Arc::new(served);
        let accept = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_t.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (served, log) = (Arc::clone(&served), Arc::clone(&log_t));
                std::thread::spawn(move || {
                    let _ = serve(stream, &served, &log);
                });
            }
        });
        Ok(Self {
            base,
            stop,
            log,
            accept: Some(accept),
            addr,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Every request so far, as `"<METHOD> <target>"`.
    pub fn requests(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(line, _)| line.clone())
            .collect()
    }

    /// The head (request line and headers) of every request so far, to search for host secrets.
    pub fn heads(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(_, head)| head.clone())
            .collect()
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

fn serve(
    mut stream: TcpStream,
    served: &BTreeMap<String, Served>,
    log: &Mutex<Vec<(String, String)>>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    let line = head.lines().next().unwrap_or("");
    let mut parts = line.split(' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    log.lock()
        .unwrap()
        .push((format!("{method} {target}"), head.to_string()));
    let path = target.split('?').next().unwrap_or("");
    let (status, content_type, headers, body, pad) = match served.get(path) {
        Some((status, ct, headers, body, pad)) => (
            *status,
            ct.as_str(),
            headers.as_slice(),
            body.as_slice(),
            *pad,
        ),
        None => (404, "text/plain", &[][..], &b"not found"[..], 0),
    };
    let mut response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len() as u64 + pad
    );
    for (k, v) in headers {
        response.push_str(&format!("{k}: {v}\r\n"));
    }
    response.push_str("\r\n");
    stream.write_all(response.as_bytes())?;
    stream.write_all(body)?;
    // A client that stops reading (it hit its own limit) ends this with a write error.
    io::copy(&mut io::repeat(b' ').take(pad), &mut stream)?;
    stream.flush()
}
