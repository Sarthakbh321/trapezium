//! The engine's ops. Each one is a capability the guest gets; keep this list small.

use deno_core::{OpState, op2};
use deno_error::JsErrorBox;

use std::sync::Arc;

use crate::SharedAssets;

/// What the guest wrote to stdout and stderr.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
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

#[op2]
#[string]
pub(crate) fn op_trz_decode(
    #[string] label: &str,
    fatal: bool,
    ignore_bom: bool,
    #[buffer] bytes: &[u8],
) -> Result<String, JsErrorBox> {
    let encoding = encoding_rs::Encoding::for_label(label.trim().as_bytes())
        .ok_or_else(|| JsErrorBox::range_error(format!("unsupported encoding: {label}")))?;
    let mut decoder = if ignore_bom {
        encoding.new_decoder_without_bom_handling()
    } else {
        encoding.new_decoder_with_bom_removal()
    };
    let cap = decoder
        .max_utf8_buffer_length(bytes.len())
        .ok_or_else(|| JsErrorBox::range_error("input too large"))?;
    let mut out = String::with_capacity(cap);
    if fatal {
        let (result, _) = decoder.decode_to_string_without_replacement(bytes, &mut out, true);
        if !matches!(result, encoding_rs::DecoderResult::InputEmpty) {
            return Err(JsErrorBox::type_error("The encoded data was not valid"));
        }
    } else {
        let _ = decoder.decode_to_string(bytes, &mut out, true);
    }
    Ok(out)
}

#[op2(fast)]
pub(crate) fn op_trz_random_fill(#[buffer] buf: &mut [u8]) -> Result<(), JsErrorBox> {
    getrandom::fill(buf).map_err(|e| JsErrorBox::generic(e.to_string()))
}

#[op2(fast)]
pub(crate) fn op_trz_write(state: &mut OpState, #[smi] stream: u32, #[string] text: &str) {
    let out = state.borrow_mut::<Output>();
    match stream {
        2 => out.stderr.push_str(text),
        _ => out.stdout.push_str(text),
    }
}
