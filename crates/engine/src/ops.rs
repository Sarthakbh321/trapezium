//! The engine's ops. Each one is a capability the guest gets; keep this list small.

use deno_core::{OpState, op2};
use deno_error::JsErrorBox;

use std::sync::Arc;

use serde::Serialize;
use trapezium_ipc::{
    Call, CallError, ErrorCode, FileKind, ModuleFormat, Reply, ResolveMode, WriteMode,
};

use crate::{SharedAssets, SharedCalls};

/// What the guest wrote to stdout and stderr: at most the output limit of each, and how many bytes
/// past it were dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub stdout_dropped: u64,
    pub stderr_dropped: u64,
}

/// The most bytes of each stream an [`Output`] keeps ([`crate::Engine::set_output_limit`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct OutputLimit(pub usize);

/// Append `text` to `kept` up to `limit` bytes in all (on a character boundary) and count the rest.
/// Once something was dropped nothing more is kept, so the output never has a hole in it.
fn keep(kept: &mut String, dropped: &mut u64, text: &str, limit: usize) {
    let mut end = if *dropped > 0 {
        0
    } else {
        limit.saturating_sub(kept.len()).min(text.len())
    };
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    kept.push_str(&text[..end]);
    *dropped += (text.len() - end) as u64;
}

#[cfg(test)]
mod output_tests {
    use super::keep;

    #[test]
    fn keeps_up_to_the_limit_on_a_char_boundary_and_counts_the_rest() {
        let (mut kept, mut dropped) = (String::new(), 0);
        keep(&mut kept, &mut dropped, "ab", 4);
        keep(&mut kept, &mut dropped, "cé", 4);
        assert_eq!((kept.as_str(), dropped), ("abc", 2));
        keep(&mut kept, &mut dropped, "x", 4);
        assert_eq!((kept.as_str(), dropped), ("abc", 3));
    }
}

fn asset(state: &OpState, path: &str) -> Result<Arc<[u8]>, JsErrorBox> {
    state
        .borrow::<SharedAssets>()
        .read(path)
        .ok_or_else(|| JsErrorBox::generic(format!("no such asset: {path}")))
}

#[op2]
#[buffer]
pub(crate) fn op_trz_asset_read(
    state: &mut OpState,
    #[string] path: &str,
) -> Result<Vec<u8>, JsErrorBox> {
    asset(state, path).map(|b| b.to_vec())
}

#[op2]
#[string]
pub(crate) fn op_trz_asset_read_text(
    state: &mut OpState,
    #[string] path: &str,
) -> Result<String, JsErrorBox> {
    let bytes = asset(state, path)?;
    String::from_utf8(bytes.to_vec())
        .map_err(|_| JsErrorBox::type_error(format!("asset is not UTF-8: {path}")))
}

#[op2(fast)]
pub(crate) fn op_trz_random_fill(#[buffer] buf: &mut [u8]) -> Result<(), JsErrorBox> {
    getrandom::fill(buf).map_err(|e| JsErrorBox::generic(e.to_string()))
}

#[op2(fast)]
pub(crate) fn op_trz_write(state: &mut OpState, #[smi] stream: u32, #[string] text: &str) {
    let limit = state
        .try_borrow::<OutputLimit>()
        .map_or(usize::MAX, |l| l.0);
    let out = state.borrow_mut::<Output>();
    match stream {
        2 => keep(&mut out.stderr, &mut out.stderr_dropped, text, limit),
        _ => keep(&mut out.stdout, &mut out.stdout_dropped, text, limit),
    }
}

/// Errors from host calls reach JS as `Error("[CODE] message")`; the JS side turns the prefix
/// into Node's `err.code`.
fn call_error(e: &CallError) -> JsErrorBox {
    let code = match e.code {
        ErrorCode::NotFound => "ENOENT",
        ErrorCode::NotADirectory => "ENOTDIR",
        ErrorCode::IsADirectory => "EISDIR",
        ErrorCode::Invalid => "EINVAL",
        ErrorCode::Module => "ERR_MODULE_NOT_FOUND",
        ErrorCode::AlreadyExists => "EEXIST",
        ErrorCode::NotEmpty => "ENOTEMPTY",
        ErrorCode::NameTooLong => "ENAMETOOLONG",
        ErrorCode::NoSpace => "ENOSPC",
        ErrorCode::NetworkDenied => "network_denied",
        ErrorCode::Network => "network",
    };
    JsErrorBox::generic(format!("[{code}] {}", e.message))
}

fn host_call(state: &OpState, call: Call) -> Result<(Reply, Vec<u8>), JsErrorBox> {
    host_call_with(state, call, &[])
}

fn host_call_with(
    state: &OpState,
    call: Call,
    body: &[u8],
) -> Result<(Reply, Vec<u8>), JsErrorBox> {
    state
        .borrow::<SharedCalls>()
        .call(call, body)
        .map_err(|e| call_error(&e))
}

/// A call that changes the VFS and replies [`Reply::Done`].
fn change(state: &OpState, call: Call, body: &[u8]) -> Result<(), JsErrorBox> {
    match host_call_with(state, call, body)? {
        (Reply::Done {}, _) => Ok(()),
        (other, _) => Err(unexpected(&other)),
    }
}

fn unexpected(reply: &Reply) -> JsErrorBox {
    JsErrorBox::generic(format!("[EINVAL] unexpected reply from host: {reply:?}"))
}

#[derive(Serialize)]
pub(crate) struct Stat {
    is_dir: bool,
    size: u64,
    /// ms since the Unix epoch.
    mtime: u64,
}

/// `null` when nothing is at `path`.
#[op2]
#[serde]
pub(crate) fn op_trz_fs_stat(
    state: &mut OpState,
    #[string] path: String,
) -> Result<Option<Stat>, JsErrorBox> {
    match state.borrow::<SharedCalls>().call(Call::Stat { path }, &[]) {
        Ok((
            Reply::Stat {
                file_kind,
                size,
                mtime_ms,
            },
            _,
        )) => Ok(Some(Stat {
            is_dir: file_kind == FileKind::Dir,
            size,
            mtime: mtime_ms,
        })),
        Ok((other, _)) => Err(unexpected(&other)),
        Err(e) if e.code == ErrorCode::NotFound => Ok(None),
        Err(e) => Err(call_error(&e)),
    }
}

#[op2]
#[buffer]
pub(crate) fn op_trz_fs_read(
    state: &mut OpState,
    #[string] path: String,
) -> Result<Vec<u8>, JsErrorBox> {
    match host_call(state, Call::ReadFile { path })? {
        (Reply::File {}, body) => Ok(body),
        (other, _) => Err(unexpected(&other)),
    }
}

/// `[[name, isDir], ...]`
#[op2]
#[serde]
pub(crate) fn op_trz_fs_readdir(
    state: &mut OpState,
    #[string] path: String,
) -> Result<Vec<(String, bool)>, JsErrorBox> {
    match host_call(state, Call::ReadDir { path })? {
        (Reply::Dir {}, body) => Ok(trapezium_ipc::decode_dir(&body)
            .into_iter()
            .map(|(kind, name)| (name, kind == FileKind::Dir))
            .collect()),
        (other, _) => Err(unexpected(&other)),
    }
}

/// Write `bytes` to a file. `mode`: `truncate` (create or replace), `append`, or `create_new`
/// (fail with `EEXIST`).
#[op2(fast)]
pub(crate) fn op_trz_fs_write(
    state: &mut OpState,
    #[string] path: String,
    #[buffer] bytes: &[u8],
    #[string] mode: &str,
) -> Result<(), JsErrorBox> {
    let mode = match mode {
        "truncate" => WriteMode::Truncate,
        "append" => WriteMode::Append,
        "create_new" => WriteMode::CreateNew,
        other => return Err(JsErrorBox::type_error(format!("bad write mode {other}"))),
    };
    change(state, Call::WriteFile { path, mode }, bytes)
}

#[op2(fast)]
pub(crate) fn op_trz_fs_mkdir(
    state: &mut OpState,
    #[string] path: String,
    recursive: bool,
) -> Result<(), JsErrorBox> {
    change(state, Call::Mkdir { path, recursive }, &[])
}

#[op2(fast)]
pub(crate) fn op_trz_fs_unlink(
    state: &mut OpState,
    #[string] path: String,
) -> Result<(), JsErrorBox> {
    change(state, Call::Unlink { path }, &[])
}

#[op2(fast)]
pub(crate) fn op_trz_fs_rmdir(
    state: &mut OpState,
    #[string] path: String,
) -> Result<(), JsErrorBox> {
    change(state, Call::Rmdir { path }, &[])
}

/// Remove a file or a whole directory tree.
#[op2(fast)]
pub(crate) fn op_trz_fs_remove_all(
    state: &mut OpState,
    #[string] path: String,
) -> Result<(), JsErrorBox> {
    change(state, Call::RemoveAll { path }, &[])
}

#[op2(fast)]
pub(crate) fn op_trz_fs_rename(
    state: &mut OpState,
    #[string] from: String,
    #[string] to: String,
) -> Result<(), JsErrorBox> {
    change(state, Call::Rename { from, to }, &[])
}

#[op2(fast)]
pub(crate) fn op_trz_fs_truncate(
    state: &mut OpState,
    #[string] path: String,
    #[number] len: u64,
) -> Result<(), JsErrorBox> {
    change(state, Call::Truncate { path, len }, &[])
}

/// Set a modification time, in ms since the Unix epoch.
#[op2(fast)]
pub(crate) fn op_trz_fs_utimes(
    state: &mut OpState,
    #[string] path: String,
    #[number] mtime_ms: u64,
) -> Result<(), JsErrorBox> {
    change(state, Call::SetTimes { path, mtime_ms }, &[])
}

/// Resolve for `require()` (`kind` = `require`) or `import` (anything else).
#[op2]
#[string]
pub(crate) fn op_trz_resolve(
    state: &mut OpState,
    #[string] specifier: String,
    #[string] referrer: String,
    #[string] kind: &str,
) -> Result<String, JsErrorBox> {
    let mode = if kind == "require" {
        ResolveMode::Require
    } else {
        ResolveMode::Import
    };
    resolve(state, specifier, referrer, mode)
}

pub(crate) fn resolve(
    state: &OpState,
    specifier: String,
    referrer: String,
    mode: ResolveMode,
) -> Result<String, JsErrorBox> {
    match host_call(
        state,
        Call::Resolve {
            specifier,
            referrer,
            mode,
        },
    )? {
        (Reply::Resolved { path }, _) => Ok(path),
        (other, _) => Err(unexpected(&other)),
    }
}

#[derive(Serialize)]
pub(crate) struct Loaded {
    format: &'static str,
    source: String,
}

pub(crate) fn load(state: &OpState, path: String) -> Result<(ModuleFormat, String), JsErrorBox> {
    match host_call(state, Call::LoadModule { path: path.clone() })? {
        (Reply::Module { format }, body) => String::from_utf8(body)
            .map(|source| (format, source))
            .map_err(|_| JsErrorBox::generic(format!("[EINVAL] {path} isn't UTF-8"))),
        (other, _) => Err(unexpected(&other)),
    }
}

/// `{ format: "esm" | "commonjs" | "json", source }`
#[op2]
#[serde]
pub(crate) fn op_trz_load(
    state: &mut OpState,
    #[string] path: String,
) -> Result<Loaded, JsErrorBox> {
    let (format, source) = load(state, path)?;
    let format = match format {
        ModuleFormat::Esm => "esm",
        ModuleFormat::CommonJs => "commonjs",
        ModuleFormat::Json => "json",
    };
    Ok(Loaded { format, source })
}

/// What [`op_trz_http`] sends: the request line and headers (the body is a separate buffer).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HttpHead {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    /// Follow redirects on the host (`fetch`'s default), or return them.
    follow: bool,
}

#[derive(Serialize)]
pub(crate) struct HttpResponse {
    status: u16,
    #[serde(rename = "statusText")]
    status_text: String,
    url: String,
    headers: Vec<(String, String)>,
    body: deno_core::ToJsBuffer,
}

/// An HTTP request, made by the host under the network policy. Blocks until the whole response
/// is back. Fails with `[network_denied]` when the policy refuses it and `[network]` when it fails.
#[op2]
#[serde]
pub(crate) fn op_trz_http(
    state: &mut OpState,
    #[serde] head: HttpHead,
    #[buffer] body: &[u8],
) -> Result<HttpResponse, JsErrorBox> {
    let call = Call::Http {
        method: head.method,
        url: head.url,
        headers: head.headers,
        follow: head.follow,
    };
    match host_call_with(state, call, body)? {
        (
            Reply::Http {
                status,
                status_text,
                url,
                headers,
            },
            body,
        ) => Ok(HttpResponse {
            status,
            status_text,
            url,
            headers,
            body: body.into(),
        }),
        (other, _) => Err(unexpected(&other)),
    }
}
