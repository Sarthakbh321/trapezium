//! The versioned core ⇄ worker protocol.
//!
//! A frame is `[u32 LE header_len][u32 LE body_len][header: JSON][body: bytes]`. The header is one
//! [`HostMsg`] or [`WorkerMsg`]. The body carries bulk bytes (code, asset contents) so they never pass
//! through JSON. Both lengths are checked against hard limits *before* anything is allocated.
//!
//! This is security-critical: the host parses frames from a worker that may be compromised. Parsing
//! never panics, and every malformed input is an [`IpcError`].

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Bumped on any incompatible change to the messages or framing.
pub const PROTOCOL_VERSION: u32 = 1;
/// Largest accepted header (JSON).
pub const MAX_HEADER: u32 = 64 * 1024;
/// Largest accepted body.
pub const MAX_BODY: u32 = 256 * 1024 * 1024;

/// Errors reading or writing frames.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// The other side closed the channel at a frame boundary.
    #[error("channel closed")]
    Closed,
    /// I/O failed (including EOF inside a frame).
    #[error("ipc i/o: {0}")]
    Io(#[from] io::Error),
    /// A length exceeded its limit.
    #[error("frame too large: {what} is {len} bytes (limit {limit})")]
    TooLarge {
        what: &'static str,
        len: u32,
        limit: u32,
    },
    /// The header wasn't a valid message.
    #[error("malformed header: {0}")]
    Header(#[from] serde_json::Error),
    /// A valid message that isn't allowed at this point in the conversation.
    #[error("unexpected message: {0}")]
    Unexpected(String),
}

/// Messages from the host (core) to the worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostMsg {
    /// First message. The worker refuses a different protocol version.
    Hello { protocol: u32 },
    /// Evaluate the body (UTF-8 JS) as a classic script and await its result.
    Eval { id: u64, name: String },
    /// Reply to [`WorkerMsg::AssetRequest`]. Body = the bytes when `found`.
    Asset { id: u64, found: bool },
    /// Exit cleanly.
    Shutdown {},
}

/// Messages from the worker to the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerMsg {
    /// The engine is up and the lockdown has been applied (or reported as unavailable).
    Ready {
        protocol: u32,
        lockdown: LockdownReport,
    },
    /// Ask the host for an asset. Answered by [`HostMsg::Asset`] with the same `id`.
    AssetRequest { id: u64, path: String },
    /// Result of [`HostMsg::Eval`].
    EvalDone {
        id: u64,
        /// The settled value as JSON, or the error message.
        result: Result<serde_json::Value, String>,
        stdout: String,
        stderr: String,
    },
    /// The worker hit an unrecoverable error and will exit.
    Fatal { message: String },
}

/// What OS lockdown the worker applied to itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockdownReport {
    /// `linux`, `macos`, `windows`, ...
    pub platform: String,
    /// `PR_SET_NO_NEW_PRIVS` (Linux).
    pub no_new_privs: bool,
    /// The syscall allowlist is installed (seccomp-bpf on Linux).
    pub syscall_filter: bool,
    /// Landlock (Linux): `full`, `partial`, `unsupported`, or `off` elsewhere.
    pub landlock: String,
    /// Resource limits are applied.
    pub rlimits: bool,
    /// The worker exits when its parent dies.
    pub parent_death: bool,
}

impl LockdownReport {
    /// The minimum for `isolation.minimum = "locked"`: no new privileges and a syscall filter.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.no_new_privs && self.syscall_filter
    }
}

/// A decoded frame: a message plus its body.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame<M> {
    pub msg: M,
    pub body: Vec<u8>,
}

/// Write one frame and flush.
///
/// # Errors
///
/// I/O errors, or [`IpcError::TooLarge`] if the header or body exceeds the limits.
pub fn write_frame<M: Serialize>(w: &mut impl Write, msg: &M, body: &[u8]) -> Result<(), IpcError> {
    let header = serde_json::to_vec(msg)?;
    let header_len = checked_len("header", header.len(), MAX_HEADER)?;
    let body_len = checked_len("body", body.len(), MAX_BODY)?;
    w.write_all(&header_len.to_le_bytes())?;
    w.write_all(&body_len.to_le_bytes())?;
    w.write_all(&header)?;
    w.write_all(body)?;
    w.flush()?;
    Ok(())
}

/// Read one frame. Returns [`IpcError::Closed`] on a clean EOF before the frame starts.
///
/// # Errors
///
/// I/O errors, oversized lengths, or a header that isn't a valid `M`.
pub fn read_frame<M: DeserializeOwned>(r: &mut impl Read) -> Result<Frame<M>, IpcError> {
    let mut lens = [0u8; 8];
    let mut filled = 0;
    while filled < lens.len() {
        match r.read(&mut lens[filled..]) {
            Ok(0) if filled == 0 => return Err(IpcError::Closed),
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let [h0, h1, h2, h3, b0, b1, b2, b3] = lens;
    let header_len = u32::from_le_bytes([h0, h1, h2, h3]);
    let body_len = u32::from_le_bytes([b0, b1, b2, b3]);
    if header_len > MAX_HEADER {
        return Err(IpcError::TooLarge {
            what: "header",
            len: header_len,
            limit: MAX_HEADER,
        });
    }
    if body_len > MAX_BODY {
        return Err(IpcError::TooLarge {
            what: "body",
            len: body_len,
            limit: MAX_BODY,
        });
    }
    let mut header = vec![0u8; header_len as usize];
    r.read_exact(&mut header)?;
    let msg = serde_json::from_slice(&header)?;
    let mut body = vec![0u8; body_len as usize];
    r.read_exact(&mut body)?;
    Ok(Frame { msg, body })
}

fn checked_len(what: &'static str, len: usize, limit: u32) -> Result<u32, IpcError> {
    match u32::try_from(len) {
        Ok(n) if n <= limit => Ok(n),
        _ => Err(IpcError::TooLarge {
            what,
            len: u32::try_from(len).unwrap_or(u32::MAX),
            limit,
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn roundtrip<M: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
        msg: M,
        body: &[u8],
    ) {
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg, body).unwrap();
        let frame: Frame<M> = read_frame(&mut buf.as_slice()).unwrap();
        assert_eq!(frame.msg, msg);
        assert_eq!(frame.body, body);
    }

    #[test]
    fn messages_roundtrip() {
        roundtrip(
            HostMsg::Hello {
                protocol: PROTOCOL_VERSION,
            },
            b"",
        );
        roundtrip(
            HostMsg::Eval {
                id: 7,
                name: "x.js".into(),
            },
            b"1 + 1",
        );
        roundtrip(HostMsg::Asset { id: 1, found: true }, &[0, 159, 255]);
        roundtrip(HostMsg::Shutdown {}, b"");
        roundtrip(
            WorkerMsg::Ready {
                protocol: 1,
                lockdown: LockdownReport::default(),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::AssetRequest {
                id: 2,
                path: "/a".into(),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::EvalDone {
                id: 3,
                result: Err("boom".into()),
                stdout: "o".into(),
                stderr: "e".into(),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::Fatal {
                message: "x".into(),
            },
            b"",
        );
    }

    #[test]
    fn clean_eof_is_closed_and_partial_is_io() {
        assert!(matches!(
            read_frame::<HostMsg>(&mut [].as_slice()),
            Err(IpcError::Closed)
        ));
        assert!(matches!(
            read_frame::<HostMsg>(&mut [1, 0].as_slice()),
            Err(IpcError::Io(_))
        ));
        let mut buf = Vec::new();
        write_frame(&mut buf, &HostMsg::Shutdown {}, b"abc").unwrap();
        buf.pop();
        assert!(matches!(
            read_frame::<HostMsg>(&mut buf.as_slice()),
            Err(IpcError::Io(_))
        ));
    }

    #[test]
    fn oversized_lengths_are_rejected_before_allocating() {
        let mut frame = (MAX_HEADER + 1).to_le_bytes().to_vec();
        frame.extend(0u32.to_le_bytes());
        assert!(matches!(
            read_frame::<HostMsg>(&mut frame.as_slice()),
            Err(IpcError::TooLarge { what: "header", .. })
        ));
        let mut frame = 2u32.to_le_bytes().to_vec();
        frame.extend(u32::MAX.to_le_bytes());
        assert!(matches!(
            read_frame::<HostMsg>(&mut frame.as_slice()),
            Err(IpcError::TooLarge { what: "body", .. })
        ));
    }

    #[test]
    fn malformed_and_unknown_headers_are_errors() {
        for header in [
            &b"{"[..],
            b"{\"type\":\"nope\"}",
            b"{\"type\":\"shutdown\",\"extra\":1}",
            b"\xff",
        ] {
            let mut frame = u32::try_from(header.len()).unwrap().to_le_bytes().to_vec();
            frame.extend(0u32.to_le_bytes());
            frame.extend(header);
            assert!(matches!(
                read_frame::<HostMsg>(&mut frame.as_slice()),
                Err(IpcError::Header(_))
            ));
        }
    }

    #[test]
    fn locked_needs_nnp_and_filter() {
        let mut r = LockdownReport {
            no_new_privs: true,
            ..Default::default()
        };
        assert!(!r.is_locked());
        r.syscall_filter = true;
        assert!(r.is_locked());
    }
}
