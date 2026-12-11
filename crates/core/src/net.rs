//! Guest network access: every request guest code makes (`fetch`, `XMLHttpRequest`, `requests`,
//! `curl`) is a [`Call::Http`](trapezium_ipc::Call::Http) the host checks against the network
//! policy and then makes itself. The worker never has a socket.
//!
//! Security rules (see the security model):
//! - `network.mode = "off"` (the default) refuses everything; `allowlist` permits the `host:port`
//!   entries in `network.allow`; `on` permits any host.
//! - The host resolves names. With `network.block_private_ranges` (the default) addresses in
//!   private, loopback, link-local, metadata and other special ranges are dropped from the
//!   answer, and the connection goes only to the addresses that were checked, so DNS rebinding
//!   can't reach them. An allow entry naming such an address literally permits it.
//! - Redirects are followed on the host, and every hop is checked again.
//! - No proxy from the host's environment: a proxy would resolve names where we can't check them.

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use trapezium_ipc::{CallError, ErrorCode};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::{Host, Url};

use crate::config::{Network as NetworkConfig, NetworkMode};

/// Largest response body accepted. It has to fit in one IPC frame with room to spare.
pub const MAX_RESPONSE: u64 = 192 * 1024 * 1024;
/// Most redirects followed for one request (as browsers do).
const MAX_REDIRECTS: usize = 20;
/// Request headers the host sets itself; the guest's values are dropped.
const HOST_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "upgrade",
    "accept-encoding",
    "proxy-authorization",
    "proxy-connection",
];

/// One HTTP request from guest code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// The response to an [`HttpRequest`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    /// The URL that answered (after redirects).
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Makes requests the policy has already permitted. [`HttpTransport`] does it over the network;
/// tests (and later embedders) serve responses of their own.
pub trait Transport: Send + Sync + fmt::Debug {
    /// Make one request, without following redirects. `timeout` bounds the whole exchange.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Network`] when the request fails, [`ErrorCode::NetworkDenied`] when the
    /// name resolves only to addresses the policy refuses.
    fn send(
        &self,
        request: &HttpRequest,
        policy: &Arc<Policy>,
        timeout: Option<Duration>,
    ) -> Result<HttpResponse, CallError>;
}

/// The network policy: `network.*` from the config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    mode: NetworkMode,
    allow: Vec<Rule>,
    block_private: bool,
}

/// One `network.allow` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    /// Lowercase host, without the `*.` of a wildcard.
    host: String,
    /// `*.host`: subdomains of `host` (not `host` itself).
    subdomains: bool,
    port: u16,
}

impl Policy {
    #[must_use]
    pub fn new(config: &NetworkConfig) -> Self {
        let allow = config
            .allow
            .iter()
            .filter_map(|entry| {
                let (host, port) = entry.rsplit_once(':')?;
                let port = port.parse().ok()?;
                let host = host.to_ascii_lowercase();
                Some(match host.strip_prefix("*.") {
                    Some(rest) => Rule {
                        host: rest.to_owned(),
                        subdomains: true,
                        port,
                    },
                    None => Rule {
                        host,
                        subdomains: false,
                        port,
                    },
                })
            })
            .collect();
        Self {
            mode: config.mode,
            allow,
            block_private: config.block_private_ranges,
        }
    }

    /// Check a URL before it's requested: its scheme, host and port, and the address when the
    /// host is one. Names are checked again, address by address, when they're resolved.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NetworkDenied`] when the policy refuses it, [`ErrorCode::Invalid`] for a URL
    /// that isn't absolute `http` or `https`.
    pub fn check(&self, url: &Url) -> Result<(), CallError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(CallError::new(
                ErrorCode::Invalid,
                format!("only http and https URLs can be fetched, not {url}"),
            ));
        }
        let (Some(host), Some(port)) = (url.host(), url.port_or_known_default()) else {
            return Err(CallError::new(
                ErrorCode::Invalid,
                format!("{url} has no host"),
            ));
        };
        let name = match &host {
            Host::Domain(d) => d.to_ascii_lowercase(),
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => ip.to_string(),
        };
        match self.mode {
            NetworkMode::Off => {
                return Err(denied(format!(
                    "network access is off (network.mode); refused {name}:{port}"
                )));
            }
            NetworkMode::Allowlist if !self.allows(&name, port) => {
                return Err(denied(format!("{name}:{port} isn't in network.allow")));
            }
            NetworkMode::Allowlist | NetworkMode::On => {}
        }
        let ip = match host {
            Host::Ipv4(ip) => Some(IpAddr::V4(ip)),
            Host::Ipv6(ip) => Some(IpAddr::V6(ip)),
            Host::Domain(_) => None,
        };
        match ip {
            Some(ip) if !self.address_allowed(ip) => Err(denied(format!(
                "{ip} is a private or special address (network.block_private_ranges)"
            ))),
            _ => Ok(()),
        }
    }

    fn allows(&self, host: &str, port: u16) -> bool {
        self.allow.iter().any(|rule| {
            rule.port == port
                && if rule.subdomains {
                    host.strip_suffix(&rule.host)
                        .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.'))
                } else {
                    host == rule.host
                }
        })
    }

    /// Whether the host may connect to `ip`: always, unless private ranges are blocked and it's in
    /// one (an allow entry naming the address itself still permits it).
    #[must_use]
    pub fn address_allowed(&self, ip: IpAddr) -> bool {
        !self.block_private
            || !is_special(ip)
            || self
                .allow
                .iter()
                .any(|rule| !rule.subdomains && rule.host.parse::<IpAddr>() == Ok(ip))
    }
}

fn denied(message: String) -> CallError {
    CallError::new(ErrorCode::NetworkDenied, message)
}

fn failed(message: impl Into<String>) -> CallError {
    CallError::new(ErrorCode::Network, message)
}

/// Addresses guest requests must not reach unless allowed by name: unspecified, loopback,
/// private, shared (CGNAT), link-local (cloud metadata), documentation, benchmarking, multicast
/// and reserved ranges, IPv6 unique-local and site-local, and IPv4 addresses embedded in IPv6
/// (mapped, compatible, NAT64, 6to4, Teredo) when the embedded address is one of these.
#[must_use]
pub fn is_special(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_special_v4(v4),
        IpAddr::V6(v6) => is_special_v6(v6),
    }
}

fn is_special_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn is_special_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_special_v4(v4);
    }
    let embedded = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
    match s {
        // Unspecified, loopback, and IPv4-compatible (deprecated) addresses.
        [0, 0, 0, 0, 0, 0, _, _] => true,
        // NAT64 (64:ff9b::/96, and the local-use 64:ff9b:1::/48).
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => is_special_v4(embedded(hi, lo)),
        [0x64, 0xff9b, 1, ..] => true,
        // 6to4: the IPv4 address follows the prefix.
        [0x2002, hi, lo, ..] => is_special_v4(embedded(hi, lo)),
        // Teredo, benchmarking, ORCHID and documentation.
        [0x2001, 0 | 2 | 0x10..=0x2f | 0xdb8, ..] => true,
        [0x3fff, ..] => true,
        // Unique local, site-local, link-local, multicast.
        [first, ..] => (first & 0xfe00) == 0xfc00 || (first & 0xffc0) >= 0xfe80,
    }
}

/// Guest network access under a policy: checks each request, then makes it through a
/// [`Transport`], following redirects when asked.
#[derive(Clone, Debug)]
pub struct Network {
    policy: Arc<Policy>,
    transport: Arc<dyn Transport>,
}

impl Default for Network {
    /// No network access (`network.mode = "off"`).
    fn default() -> Self {
        Self::new(&NetworkConfig::default())
    }
}

impl Network {
    /// Network access as `config` allows, over the network.
    #[must_use]
    pub fn new(config: &NetworkConfig) -> Self {
        Self::with_transport(config, Arc::new(HttpTransport::new()))
    }

    /// Network access as `config` allows, through `transport` (tests serve responses).
    #[must_use]
    pub fn with_transport(config: &NetworkConfig, transport: Arc<dyn Transport>) -> Self {
        Self {
            policy: Arc::new(Policy::new(config)),
            transport,
        }
    }

    /// Make a guest's request. `timeout` is what's left of the run's time limit.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NetworkDenied`] when the policy refuses the request or a redirect,
    /// [`ErrorCode::Network`] when it fails, [`ErrorCode::Invalid`] for a bad URL or method.
    pub fn request(
        &self,
        mut request: HttpRequest,
        follow: bool,
        timeout: Option<Duration>,
    ) -> Result<HttpResponse, CallError> {
        let mut url = parse(&request.url)?;
        if request.method.is_empty()
            || !request
                .method
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(CallError::new(
                ErrorCode::Invalid,
                format!("invalid method {:?}", request.method),
            ));
        }
        request
            .headers
            .retain(|(name, _)| !HOST_HEADERS.contains(&name.to_ascii_lowercase().as_str()));
        for hop in 0.. {
            self.policy.check(&url)?;
            request.url = url.to_string();
            let response = self.transport.send(&request, &self.policy, timeout)?;
            let location = response
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("location"))
                .map(|(_, value)| value.as_str());
            let redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
            let (true, true, Some(location)) = (follow, redirect, location) else {
                return Ok(response);
            };
            if hop == MAX_REDIRECTS {
                return Err(failed(format!(
                    "too many redirects (more than {MAX_REDIRECTS}) from {}",
                    request.url
                )));
            }
            let next = url
                .join(location)
                .map_err(|e| failed(format!("bad redirect to {location:?}: {e}")))?;
            redirect_request(&mut request, response.status, &url, &next);
            url = next;
        }
        unreachable!("the loop returns")
    }
}

fn parse(url: &str) -> Result<Url, CallError> {
    Url::parse(url)
        .map_err(|e| CallError::new(ErrorCode::Invalid, format!("invalid URL {url:?}: {e}")))
}

/// Change a request for the next hop of a redirect, as the Fetch standard does: 303 (and 301/302
/// for POST) become a GET without a body, and credentials don't go to another origin.
fn redirect_request(request: &mut HttpRequest, status: u16, from: &Url, to: &Url) {
    let to_get = (status == 303 && request.method != "HEAD")
        || (matches!(status, 301 | 302) && request.method == "POST");
    if to_get {
        request.method = "GET".to_owned();
        request.body.clear();
        request
            .headers
            .retain(|(name, _)| !name.to_ascii_lowercase().starts_with("content-"));
    }
    if from.origin() != to.origin() {
        request.headers.retain(|(name, _)| {
            !matches!(
                name.to_ascii_lowercase().as_str(),
                "authorization" | "cookie" | "proxy-authorization"
            )
        });
    }
}

/// An embedder's function that answers guest requests in place of the network (a provider, as
/// ADR 0008 plans): it gets only requests the policy permits, each redirect hop separately, and
/// what's left of the run's time limit. An `Err` is the failure message the guest sees.
pub type Handler =
    dyn Fn(&HttpRequest, Option<Duration>) -> Result<HttpResponse, String> + Send + Sync;

/// [`Transport`] through a [`Handler`]. Names aren't resolved: the handler decides what each URL
/// means.
#[derive(Clone)]
pub struct HandlerTransport(Arc<Handler>);

impl HandlerTransport {
    #[must_use]
    pub fn new(handler: Arc<Handler>) -> Self {
        Self(handler)
    }
}

impl fmt::Debug for HandlerTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HandlerTransport")
    }
}

impl Transport for HandlerTransport {
    fn send(
        &self,
        request: &HttpRequest,
        _policy: &Arc<Policy>,
        timeout: Option<Duration>,
    ) -> Result<HttpResponse, CallError> {
        let mut response = (self.0)(request, timeout).map_err(failed)?;
        if !(100..=599).contains(&response.status) {
            return Err(failed(format!(
                "the network handler answered {} with status {}",
                request.url, response.status
            )));
        }
        if response.url.is_empty() {
            response.url.clone_from(&request.url);
        }
        if u64::try_from(response.body.len()).unwrap_or(u64::MAX) > MAX_RESPONSE {
            return Err(failed(format!(
                "the response from {} is larger than {MAX_RESPONSE} bytes",
                request.url
            )));
        }
        Ok(response)
    }
}

/// [`Transport`] over HTTP(S) with ureq (rustls, Mozilla's roots), connecting only to addresses
/// the policy allows.
#[derive(Debug)]
pub struct HttpTransport {
    config: ureq::config::Config,
}

impl Default for HttpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpTransport {
    #[must_use]
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .allow_non_standard_methods(true)
            .user_agent(concat!("trapezium/", env!("CARGO_PKG_VERSION")))
            .build();
        Self { config }
    }
}

impl Transport for HttpTransport {
    fn send(
        &self,
        request: &HttpRequest,
        policy: &Arc<Policy>,
        timeout: Option<Duration>,
    ) -> Result<HttpResponse, CallError> {
        let agent = ureq::Agent::with_parts(
            self.config.clone(),
            DefaultConnector::new(),
            CheckedResolver(Arc::clone(policy)),
        );
        let mut builder = ureq::http::Request::builder()
            .method(request.method.as_str())
            .uri(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let http_request = builder
            .body(request.body.clone())
            .map_err(|e| CallError::new(ErrorCode::Invalid, e.to_string()))?;
        let http_request = agent
            .configure_request(http_request)
            .timeout_global(timeout)
            .build();
        let mut response = agent
            .run(http_request)
            .map_err(|e| ureq_error(&request.url, e))?;
        let status = response.status();
        let mut headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE)
            .read_to_vec()
            .map_err(|e| ureq_error(&request.url, e))?;
        // ureq decodes gzip: the guest gets the decoded body, so the headers mustn't promise
        // another encoding or length.
        let decoded = headers
            .iter()
            .any(|(n, v)| n == "content-encoding" && v.trim().eq_ignore_ascii_case("gzip"));
        if decoded {
            headers.retain(|(n, _)| n != "content-encoding" && n != "content-length");
            headers.push(("content-length".to_owned(), body.len().to_string()));
        }
        Ok(HttpResponse {
            status: status.as_u16(),
            status_text: status.canonical_reason().unwrap_or("").to_owned(),
            url: request.url.clone(),
            headers,
            body,
        })
    }
}

fn ureq_error(url: &str, e: ureq::Error) -> CallError {
    match e {
        ureq::Error::Io(io) if io.kind() == io::ErrorKind::PermissionDenied => {
            denied(io.to_string())
        }
        ureq::Error::BodyExceedsLimit(limit) => failed(format!(
            "the response from {url} is larger than {limit} bytes"
        )),
        ureq::Error::Timeout(_) => failed(format!("{url}: timed out")),
        ureq::Error::HostNotFound => failed(format!("{url}: host not found")),
        e => failed(format!("{url}: {e}")),
    }
}

/// Resolves on the host and keeps only the addresses the policy allows, so the connection can't
/// go anywhere that wasn't checked.
#[derive(Debug)]
struct CheckedResolver(Arc<Policy>);

impl Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let all = DefaultResolver::default().resolve(uri, config, timeout)?;
        let mut kept = self.empty();
        for addr in all
            .iter()
            .copied()
            .filter(|a: &SocketAddr| self.0.address_allowed(a.ip()))
        {
            kept.push(addr);
        }
        if kept.is_empty() {
            let host = uri.host().unwrap_or_default();
            return Err(ureq::Error::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{host} resolves only to private or special addresses \
                     (network.block_private_ranges)"
                ),
            )));
        }
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn config(mode: NetworkMode, allow: &[&str]) -> NetworkConfig {
        NetworkConfig {
            mode,
            allow: allow.iter().map(|s| (*s).to_owned()).collect(),
            block_private_ranges: true,
        }
    }

    fn check(policy: &Policy, url: &str) -> Result<(), ErrorCode> {
        policy.check(&Url::parse(url).unwrap()).map_err(|e| e.code)
    }

    #[test]
    fn off_refuses_everything() {
        let p = Policy::new(&config(NetworkMode::Off, &[]));
        assert_eq!(
            check(&p, "https://example.com/"),
            Err(ErrorCode::NetworkDenied)
        );
    }

    #[test]
    fn allowlist_matches_host_and_port() {
        let p = Policy::new(&config(
            NetworkMode::Allowlist,
            &[
                "api.example.com:443",
                "*.GitHub.com:443",
                "plain.example.com:80",
            ],
        ));
        assert_eq!(check(&p, "https://api.example.com/v1"), Ok(()));
        assert_eq!(check(&p, "https://API.Example.com:443/"), Ok(()));
        assert_eq!(check(&p, "http://plain.example.com/"), Ok(()));
        assert_eq!(check(&p, "https://raw.github.com/x"), Ok(()));
        assert_eq!(check(&p, "https://a.b.github.com/x"), Ok(()));
        for refused in [
            "https://api.example.com:8443/",
            "http://api.example.com/",
            "https://github.com/",
            "https://evilgithub.com/",
            "https://api.example.com.evil.net/",
            "https://example.com/",
        ] {
            assert_eq!(
                check(&p, refused),
                Err(ErrorCode::NetworkDenied),
                "{refused}"
            );
        }
        assert_eq!(check(&p, "ftp://api.example.com/"), Err(ErrorCode::Invalid));
        assert_eq!(check(&p, "file:///etc/passwd"), Err(ErrorCode::Invalid));
    }

    #[test]
    fn private_addresses_are_refused_in_every_spelling() {
        let p = Policy::new(&config(NetworkMode::On, &[]));
        for url in [
            "http://127.0.0.1/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://0177.0.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.1.2.3/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:a9fe:a9fe]/",
            "http://[fd00:ec2::254]/",
            "http://[fe80::1]/",
            "http://[64:ff9b::7f00:1]/",
            "http://[2002:7f00:1::]/",
            "http://0.0.0.0/",
            "http://100.100.100.200/",
        ] {
            assert_eq!(check(&p, url), Err(ErrorCode::NetworkDenied), "{url}");
        }
        assert_eq!(check(&p, "http://93.184.215.14/"), Ok(()));
        assert_eq!(
            check(&p, "http://[2606:2800:21f:cb07:6820:80da:af6b:8b2c]/"),
            Ok(())
        );
    }

    #[test]
    fn a_private_address_can_be_allowed_by_name() {
        let p = Policy::new(&config(NetworkMode::Allowlist, &["10.0.0.5:8080"]));
        assert_eq!(check(&p, "http://10.0.0.5:8080/"), Ok(()));
        assert!(!p.address_allowed("10.0.0.6".parse().unwrap()));
        let open = Policy::new(&NetworkConfig {
            block_private_ranges: false,
            ..config(NetworkMode::On, &[])
        });
        assert_eq!(check(&open, "http://127.0.0.1:3000/"), Ok(()));
    }

    #[test]
    fn special_ranges() {
        for ip in [
            "192.168.1.1",
            "172.31.255.255",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "fc00::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
        ] {
            assert!(is_special(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "2002:808:808::",
        ] {
            assert!(!is_special(ip.parse().unwrap()), "{ip}");
        }
    }

    /// A canned response: URL, status, headers.
    type Page = (&'static str, u16, Vec<(String, String)>);

    /// Serves canned responses by URL and records the requests it got.
    #[derive(Debug, Default)]
    struct Canned {
        responses: Vec<Page>,
        seen: Mutex<Vec<HttpRequest>>,
    }

    impl Transport for Canned {
        fn send(
            &self,
            request: &HttpRequest,
            _: &Arc<Policy>,
            _: Option<Duration>,
        ) -> Result<HttpResponse, CallError> {
            self.seen.lock().unwrap().push(request.clone());
            let (_, status, headers) = self
                .responses
                .iter()
                .find(|(url, ..)| *url == request.url)
                .ok_or_else(|| failed("no such page"))?;
            Ok(HttpResponse {
                status: *status,
                url: request.url.clone(),
                headers: headers.clone(),
                body: b"ok".to_vec(),
                ..HttpResponse::default()
            })
        }
    }

    fn location(to: &str) -> Vec<(String, String)> {
        vec![("Location".to_owned(), to.to_owned())]
    }

    #[test]
    fn redirects_are_followed_and_every_hop_is_checked() {
        let canned = Arc::new(Canned {
            responses: vec![
                ("https://a.example.com/start", 303, location("/next")),
                (
                    "https://a.example.com/next",
                    302,
                    location("https://b.example.com/end"),
                ),
                ("https://b.example.com/end", 200, vec![]),
                (
                    "https://a.example.com/out",
                    301,
                    location("https://evil.example.net/"),
                ),
                (
                    "https://a.example.com/local",
                    307,
                    location("http://127.0.0.1/"),
                ),
            ],
            ..Canned::default()
        });
        let net = Network::with_transport(
            &config(
                NetworkMode::Allowlist,
                &["a.example.com:443", "b.example.com:443"],
            ),
            canned.clone(),
        );
        let post = |url: &str| HttpRequest {
            method: "POST".to_owned(),
            url: url.to_owned(),
            headers: vec![
                ("Authorization".to_owned(), "Bearer t".to_owned()),
                ("Content-Type".to_owned(), "text/plain".to_owned()),
                ("Host".to_owned(), "evil.example.net".to_owned()),
            ],
            body: b"data".to_vec(),
        };
        let r = net
            .request(post("https://a.example.com/start"), true, None)
            .unwrap();
        assert_eq!(
            (r.status, r.url.as_str()),
            (200, "https://b.example.com/end")
        );
        let seen = canned.seen.lock().unwrap().clone();
        assert_eq!(seen[0].method, "POST");
        assert!(!seen[0].headers.iter().any(|(n, _)| n == "Host"));
        assert_eq!((seen[1].method.as_str(), seen[1].body.len()), ("GET", 0));
        assert!(seen[1].headers.iter().any(|(n, _)| n == "Authorization"));
        assert!(!seen[1].headers.iter().any(|(n, _)| n == "Content-Type"));
        assert!(!seen[2].headers.iter().any(|(n, _)| n == "Authorization"));

        let manual = net
            .request(post("https://a.example.com/start"), false, None)
            .unwrap();
        assert_eq!(manual.status, 303);
        for url in ["https://a.example.com/out", "https://a.example.com/local"] {
            let e = net.request(post(url), true, None).unwrap_err();
            assert_eq!(e.code, ErrorCode::NetworkDenied, "{url}: {}", e.message);
        }
    }

    #[test]
    fn redirect_loops_end() {
        let canned = Arc::new(Canned {
            responses: vec![("https://a.example.com/loop", 302, location("/loop"))],
            ..Canned::default()
        });
        let net = Network::with_transport(&config(NetworkMode::On, &[]), canned.clone());
        let get = HttpRequest {
            method: "GET".to_owned(),
            url: "https://a.example.com/loop".to_owned(),
            ..HttpRequest::default()
        };
        let e = net.request(get, true, None).unwrap_err();
        assert!(e.message.contains("too many redirects"), "{}", e.message);
        assert_eq!(canned.seen.lock().unwrap().len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn a_handler_answers_only_what_the_policy_permits() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let handler: Arc<Handler> = Arc::new(move |req: &HttpRequest, _| {
            log.lock().unwrap().push(req.url.clone());
            match req.url.as_str() {
                "https://a.example.com/bad" => Ok(HttpResponse {
                    status: 1000,
                    ..HttpResponse::default()
                }),
                "https://a.example.com/x" => Ok(HttpResponse {
                    status: 200,
                    body: b"hi".to_vec(),
                    ..HttpResponse::default()
                }),
                _ => Err("no such page".to_owned()),
            }
        });
        let net = Network::with_transport(
            &config(NetworkMode::Allowlist, &["a.example.com:443"]),
            Arc::new(HandlerTransport::new(handler)),
        );
        let get = |url: &str| HttpRequest {
            method: "GET".to_owned(),
            url: url.to_owned(),
            ..HttpRequest::default()
        };
        let r = net
            .request(get("https://a.example.com/x"), true, None)
            .unwrap();
        assert_eq!(
            (r.status, r.url.as_str(), r.body.as_slice()),
            (200, "https://a.example.com/x", b"hi".as_slice())
        );
        let e = net
            .request(get("https://a.example.com/y"), true, None)
            .unwrap_err();
        assert_eq!(
            (e.code, e.message.as_str()),
            (ErrorCode::Network, "no such page")
        );
        assert_eq!(
            net.request(get("https://a.example.com/bad"), true, None)
                .unwrap_err()
                .code,
            ErrorCode::Network
        );
        let e = net
            .request(get("https://b.example.com/"), true, None)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::NetworkDenied);
        assert_eq!(
            seen.lock().unwrap().len(),
            3,
            "a refused request never reaches the handler"
        );
    }

    #[test]
    fn bad_methods_and_urls_are_invalid() {
        let net =
            Network::with_transport(&config(NetworkMode::On, &[]), Arc::new(Canned::default()));
        let req = |method: &str, url: &str| HttpRequest {
            method: method.to_owned(),
            url: url.to_owned(),
            ..HttpRequest::default()
        };
        for (m, u) in [
            ("GE T", "https://x.com/"),
            ("", "https://x.com/"),
            ("GET", "not a url"),
            ("GET", "data:text/plain,hi"),
        ] {
            assert_eq!(
                net.request(req(m, u), true, None).unwrap_err().code,
                ErrorCode::Invalid,
                "{m} {u}"
            );
        }
    }

    #[test]
    fn the_resolver_drops_refused_addresses() {
        let policy = Arc::new(Policy::new(&config(NetworkMode::On, &[])));
        let resolver = CheckedResolver(policy);
        let uri: ureq::http::Uri = "http://127.0.0.1:9/".parse().unwrap();
        let cfg = ureq::config::Config::default();
        let timeout = NextTimeout {
            after: ureq::unversioned::transport::time::Duration::NotHappening,
            reason: ureq::Timeout::Global,
            per_read: None,
            per_write: None,
        };
        let e = resolver.resolve(&uri, &cfg, timeout).unwrap_err();
        assert!(matches!(&e, ureq::Error::Io(io) if io.kind() == io::ErrorKind::PermissionDenied));
        assert_eq!(ureq_error("u", e).code, ErrorCode::NetworkDenied);
    }
}
