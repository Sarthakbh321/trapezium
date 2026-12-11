//! `curl` and `wget` (bashkit's) send their requests as host calls: the host checks each against
//! the sandbox's network policy and makes it, as it does for guest code. bashkit's own allowlist
//! lets everything through to here, and its DNS precheck is off: the worker has no network, and
//! the host resolves names itself.

use bashkit::{HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest, async_trait};
use trapezium_ipc::{Call, ErrorCode, Reply};

use crate::Link;

pub(crate) struct HostTransport {
    link: Link,
}

impl HostTransport {
    pub(crate) fn new(link: Link) -> Self {
        Self { link }
    }
}

#[async_trait]
impl HttpTransport for HostTransport {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        let call = Call::Http {
            method: request.method.as_str().to_owned(),
            url: request.url,
            headers: request.headers,
            // curl follows redirects itself with -L, one hop per request.
            follow: false,
        };
        let body = request.body.unwrap_or_default();
        let limit = request.max_response_bytes;
        let reply = self
            .link
            .call(move |host| host.call(call, &body))
            .ok_or_else(|| HttpTransportError::Transport("the network is not available".into()))?;
        match reply {
            Ok((
                Reply::Http {
                    status, headers, ..
                },
                body,
            )) => {
                if body.len() > limit {
                    return Err(HttpTransportError::TooLarge(format!(
                        "{} bytes, the limit is {limit}",
                        body.len()
                    )));
                }
                Ok(HttpResponse {
                    status,
                    headers,
                    body,
                })
            }
            Ok((other, _)) => Err(HttpTransportError::Transport(format!(
                "unexpected reply {other:?}"
            ))),
            Err(e) if e.code == ErrorCode::NetworkDenied => Err(HttpTransportError::Denied(
                format!("{} (network_denied)", e.message),
            )),
            Err(e) if e.message.ends_with("timed out") => Err(HttpTransportError::Timeout),
            Err(e) => Err(HttpTransportError::Transport(e.message)),
        }
    }
}
