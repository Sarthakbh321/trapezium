//! `fetch` is deno_fetch's (Headers, Request, Response, FormData, EventSource, fetch itself), with
//! its network ops replaced by ours: a request becomes one host call ([`Call::Http`]), which the
//! host checks against the network policy and makes itself. deno_fetch's own HTTP client is never
//! created. deno_fetch follows redirects itself, one request per hop, so the host checks each hop.
//! See ADR 0022.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use deno_core::convert::{ByteString, Uint8Array};
use deno_core::{AsyncResult, BufView, OpDecl, OpState, Resource, ResourceId, op2};
use deno_error::JsErrorBox;
use deno_fetch::{FetchResponse, FetchReturn};
use trapezium_ipc::{Call, ErrorCode, Reply};

use crate::SharedCalls;

/// Swap deno_fetch's network ops for ours (the middleware of its extension).
pub(crate) fn replace_ops(op: OpDecl) -> OpDecl {
    match op.name {
        "op_fetch" => op.with_implementation_from(&op_trz_fetch()),
        "op_fetch_send" => op.with_implementation_from(&op_trz_fetch_send()),
        "op_fetch_custom_client" => op.with_implementation_from(&op_trz_fetch_custom_client()),
        _ => op,
    }
}

/// A request waiting for `op_fetch_send`.
struct PendingRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Body,
}

enum Body {
    Bytes(Vec<u8>),
    /// A stream's resource (deno_web's), read to the end before the request is sent.
    Stream(ResourceId),
}

impl Resource for PendingRequest {
    fn name(&self) -> Cow<'_, str> {
        "trzFetchRequest".into()
    }
}

/// A response body, already complete.
struct ResponseBody {
    bytes: RefCell<Vec<u8>>,
}

impl Resource for ResponseBody {
    fn name(&self) -> Cow<'_, str> {
        "trzFetchResponseBody".into()
    }

    fn read(self: Rc<Self>, limit: usize) -> AsyncResult<BufView> {
        Box::pin(async move {
            let mut bytes = self.bytes.borrow_mut();
            let n = limit.min(bytes.len());
            let rest = bytes.split_off(n);
            let chunk = std::mem::replace(&mut *bytes, rest);
            Ok(BufView::from(chunk))
        })
    }

    fn size_hint(&self) -> (u64, Option<u64>) {
        let n = self.bytes.borrow().len() as u64;
        (n, Some(n))
    }
}

fn lossy(s: &ByteString) -> String {
    String::from_utf8_lossy(s).into_owned()
}

#[op2(stack_trace)]
#[allow(clippy::too_many_arguments, reason = "deno_fetch's op_fetch signature")]
fn op_trz_fetch(
    state: &mut OpState,
    #[scoped] method: ByteString,
    #[string] url: String,
    #[scoped] headers: Vec<(ByteString, ByteString)>,
    #[smi] client_rid: Option<u32>,
    has_body: bool,
    data: Option<Uint8Array>,
    #[smi] resource: Option<ResourceId>,
) -> Result<FetchReturn, JsErrorBox> {
    if client_rid.is_some() {
        return Err(JsErrorBox::type_error(
            "custom HTTP clients aren't available in the sandbox",
        ));
    }
    let body = match (has_body, data, resource) {
        (true, Some(data), _) => Body::Bytes(data.to_vec()),
        (true, None, Some(rid)) => Body::Stream(rid),
        _ => Body::Bytes(Vec::new()),
    };
    let request = PendingRequest {
        method: lossy(&method),
        url,
        headers: headers.iter().map(|(n, v)| (lossy(n), lossy(v))).collect(),
        body,
    };
    Ok(FetchReturn {
        request_rid: state.resource_table.add(request),
        cancel_handle_rid: None,
    })
}

async fn read_all(state: &Rc<RefCell<OpState>>, rid: ResourceId) -> Result<Vec<u8>, JsErrorBox> {
    let resource = state
        .borrow()
        .resource_table
        .get_any(rid)
        .map_err(JsErrorBox::from_err)?;
    let mut out = Vec::new();
    loop {
        let chunk = resource.clone().read(64 * 1024).await?;
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
    }
    resource.close();
    Ok(out)
}

#[op2]
async fn op_trz_fetch_send(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: ResourceId,
) -> Result<FetchResponse, JsErrorBox> {
    let request = state
        .borrow_mut()
        .resource_table
        .take::<PendingRequest>(rid)
        .map_err(JsErrorBox::from_err)?;
    let request =
        Rc::try_unwrap(request).map_err(|_| JsErrorBox::generic("the request was sent twice"))?;
    let body = match request.body {
        Body::Bytes(bytes) => bytes,
        Body::Stream(rid) => read_all(&state, rid).await?,
    };
    let call = Call::Http {
        method: request.method,
        url: request.url.clone(),
        headers: request.headers,
        follow: false,
    };
    let calls = state.borrow().borrow::<SharedCalls>().clone();
    let (reply, bytes) = match calls.call(call, &body) {
        Ok(reply) => reply,
        // fetch rejects with `TypeError: fetch failed`, the reason in its cause (as Node's does);
        // a refusal names its documented code.
        Err(e) => {
            let cause = if e.code == ErrorCode::NetworkDenied {
                format!("{} (network_denied)", e.message)
            } else {
                e.message
            };
            return Ok(FetchResponse {
                error: Some((format!("request to {} failed", request.url), cause)),
                ..FetchResponse::default()
            });
        }
    };
    let Reply::Http {
        status,
        status_text,
        url,
        headers,
    } = reply
    else {
        return Err(JsErrorBox::generic(format!("unexpected reply {reply:?}")));
    };
    let size = bytes.len() as u64;
    let response_rid = state.borrow_mut().resource_table.add(ResponseBody {
        bytes: RefCell::new(bytes),
    });
    Ok(FetchResponse {
        status,
        status_text,
        headers: headers
            .into_iter()
            .map(|(n, v)| (n.into_bytes().into(), v.into_bytes().into()))
            .collect(),
        url,
        response_rid,
        content_length: Some(size),
        body_decoded: false,
        error: None,
    })
}

/// `Deno.createHttpClient` (proxies, certificates): not offered; the host makes every request.
#[op2(fast)]
#[smi]
fn op_trz_fetch_custom_client(_state: &mut OpState) -> Result<ResourceId, JsErrorBox> {
    Err(JsErrorBox::type_error(
        "custom HTTP clients aren't available in the sandbox",
    ))
}
