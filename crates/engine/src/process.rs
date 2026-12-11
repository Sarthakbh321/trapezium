//! Processes guest code starts (`child_process`, Python's `subprocess`): each is a shell script the
//! embedder runs to completion (in the worker, a host call: the host runs it in a new worker), see
//! ADR 0023.

use std::rc::Rc;
use std::time::Duration;

use deno_core::{OpState, op2};
use deno_error::JsErrorBox;
use serde::{Deserialize, Serialize};

/// Starts processes for guest code.
pub trait Processes {
    /// Run `request` to completion with `stdin`.
    ///
    /// # Errors
    ///
    /// Why the process couldn't run at all (not a nonzero exit, which is an [`ProcessOutput`]).
    fn run(&self, request: ProcessRequest, stdin: &[u8]) -> Result<ProcessOutput, String>;
}

pub(crate) type SharedProcesses = Rc<dyn Processes>;

/// A process to run: a shell script (`spawn`'s command and arguments arrive quoted).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProcessRequest {
    pub script: String,
    pub cwd: String,
    /// The whole environment (a child doesn't inherit anything else).
    pub env: Vec<(String, String)>,
    /// Stop it after this long.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl ProcessRequest {
    #[must_use]
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout_ms
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis)
    }
}

/// What a process printed and returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
    /// It ran past its timeout and was stopped.
    pub timed_out: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpawnResult {
    stdout: deno_core::ToJsBuffer,
    stderr: deno_core::ToJsBuffer,
    status: i32,
    timed_out: bool,
}

/// Run a process to completion. Fails with `[not_supported]` where the embedder starts none.
#[op2]
#[serde]
pub(crate) fn op_trz_spawn(
    state: &mut OpState,
    #[serde] request: ProcessRequest,
    #[buffer] stdin: &[u8],
) -> Result<SpawnResult, JsErrorBox> {
    let Some(processes) = state.try_borrow::<SharedProcesses>().cloned() else {
        return Err(JsErrorBox::generic(
            "[not_supported] processes can't be started here",
        ));
    };
    let out = processes
        .run(request, stdin)
        .map_err(|e| JsErrorBox::generic(format!("[failed] {e}")))?;
    Ok(SpawnResult {
        stdout: out.stdout.into(),
        stderr: out.stderr.into(),
        status: out.exit_code,
        timed_out: out.timed_out,
    })
}
