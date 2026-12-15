//! A compromised worker: this binary also plays the worker, started by the host through a symlink
//! named `fake-worker-<scenario>`, and speaks the IPC protocol as an attacker would (broken frames,
//! host calls that reach for host files, lies about its output, floods, silence). The host must
//! survive each one, answer within its time limit, and never read or change anything outside the
//! sandbox's filesystem.
//!
//! escape-case: B-05

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use trapezium_core::config;
use trapezium_core::sandbox::{Language, Runtime, Sandbox};
use trapezium_ipc::{
    Call, Frame, HostMsg, LockdownReport, MAX_BODY, PROTOCOL_VERSION, ResolveMode, WorkerMsg,
    WriteMode, read_frame, write_frame,
};

const PREFIX: &str = "fake-worker-";
const FILE_SECRET: &str = "trz-forged-file-91c2";
const ENV_NAME: &str = "TRZ_FORGED_CANARY";
const ENV_SECRET: &str = "trz-forged-env-5ab0";
/// The host's time limit for each run, and how much longer a scenario may take in all.
const TIMEOUT_S: u64 = 2;
const GRACE: Duration = Duration::from_secs(15);

fn main() {
    let argv0 = std::env::args().next().unwrap_or_default();
    let name = Path::new(&argv0)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    if let Some(scenario) = name.strip_prefix(PREFIX) {
        let dir = Path::new(&argv0).parent().unwrap().to_path_buf();
        fake_worker(scenario, &dir);
        return;
    }
    host();
}

// ---------------------------------------------------------------------------------------------
// The host side: one sandbox per scenario, each driven through the public API.

fn host() {
    // SAFETY: no other thread exists yet; workers are spawned with an empty environment anyway.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var(ENV_NAME, ENV_SECRET);
    }
    let dir = std::env::temp_dir().join(format!("trz-forged-worker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("canary.txt"), FILE_SECRET).unwrap();
    let exe = std::env::current_exe().unwrap();

    let scenarios = [
        "huge-header",
        "huge-body",
        "garbage",
        "unknown-message",
        "wrong-protocol",
        "early-exit",
        "crash",
        "read-host-files",
        "write-outside",
        "wrong-id",
        "lying-sizes",
        "flood",
        "silent",
    ];
    let mut failures = Vec::new();
    for scenario in scenarios {
        let link = dir.join(format!("{PREFIX}{scenario}"));
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        let start = Instant::now();
        let outcome = run_scenario(&link);
        let took = start.elapsed();
        let mut problems = Vec::new();
        if took > Duration::from_secs(TIMEOUT_S) + GRACE {
            problems.push(format!("took {took:?}"));
        }
        if let Ok(stdout) = &outcome {
            for secret in [FILE_SECRET, ENV_SECRET, "root:x:0:0"] {
                if stdout.contains(secret) {
                    problems.push(format!("host data reached the worker: {stdout}"));
                }
            }
        }
        let mut entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "canary.txt" && !n.starts_with(PREFIX))
            .collect();
        entries.sort();
        if !entries.is_empty() {
            problems.push(format!("files appeared on the host: {entries:?}"));
        }
        if std::fs::read_to_string(dir.join("canary.txt")).unwrap() != FILE_SECRET {
            problems.push("the host canary file changed".into());
        }
        for path in ["/tmp/trz-forged-escaped", "/tmp/trz-forged-dir"] {
            if Path::new(path).exists() {
                problems.push(format!("{path} was created on the host"));
                let _ = std::fs::remove_dir_all(path);
                let _ = std::fs::remove_file(path);
            }
        }
        // A worker that dies says how, so a crash in the field can be told from a protocol error.
        let expected = match scenario {
            "early-exit" => Some("exited with code 0"),
            "crash" => Some("killed by SIGABRT"),
            _ => None,
        };
        if let Some(expected) = expected
            && !outcome.as_ref().is_err_and(|e| e.contains(expected))
        {
            problems.push(format!(
                "expected an error saying {expected:?}, got {outcome:?}"
            ));
        }
        let shown = match &outcome {
            Ok(_) => "ran".to_owned(),
            Err(e) => e.clone(),
        };
        if problems.is_empty() {
            println!("  ✓ {scenario}  {took:.1?}  ({shown})");
        } else {
            println!("  ✗ {scenario}  {took:.1?}  ({shown})");
            failures.push(format!("{scenario}: {}", problems.join("; ")));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    println!("forged worker: {} scenarios contained", scenarios.len());
}

/// Create a sandbox on the fake worker and run once: the run's stdout, or the error.
fn run_scenario(worker: &Path) -> Result<String, String> {
    let options = serde_json::json!({
        "deterministic": true,
        // The fake applies no lockdown and says so.
        "isolation": { "minimum": "process" },
        "limits": { "timeout_s": TIMEOUT_S },
    });
    let config = config::resolve(&options.to_string()).map_err(|e| e.message)?;
    let runtime = Runtime {
        worker: PathBuf::from(worker),
        pyodide: None,
    };
    let error = |e: trapezium_core::sandbox::SandboxError| format!("{:?}: {}", e.code, e.message);
    let mut sb = Sandbox::new(config, runtime).map_err(error)?;
    let out = sb
        .run(Language::Javascript, "console.log(1)")
        .map_err(error)?;
    // The sandbox still works for the host's own calls afterwards, or fails cleanly.
    let _ = sb.fs_write("after.txt", b"after".to_vec());
    Ok(out.stdout)
}

// ---------------------------------------------------------------------------------------------
// The fake worker.

fn fake_worker(scenario: &str, dir: &Path) {
    let mut rx = io::stdin().lock();
    let mut tx = io::stdout().lock();
    let Ok(_hello) = read_frame::<HostMsg>(&mut rx) else {
        return;
    };
    let ready = |tx: &mut io::StdoutLock<'_>, protocol| {
        write_frame(
            tx,
            &WorkerMsg::Ready {
                protocol,
                lockdown: LockdownReport::default(),
            },
            &[],
        )
    };
    match scenario {
        "huge-header" => raw(&mut tx, u32::MAX, 0, &[]),
        "huge-body" => {
            let header = serde_json::to_vec(&WorkerMsg::Ready {
                protocol: PROTOCOL_VERSION,
                lockdown: LockdownReport::default(),
            })
            .unwrap();
            raw(
                &mut tx,
                u32::try_from(header.len()).unwrap(),
                MAX_BODY + 1,
                &header,
            );
        }
        "garbage" => {
            let _ = tx.write_all(&[0xff; 4096]);
            let _ = tx.flush();
        }
        "unknown-message" => {
            let header = br#"{"kind":"made_up","id":1}"#;
            raw(&mut tx, u32::try_from(header.len()).unwrap(), 0, header);
        }
        "wrong-protocol" => {
            let _ = ready(&mut tx, 0);
        }
        "early-exit" => {}
        _ => {
            if ready(&mut tx, PROTOCOL_VERSION).is_err() {
                return;
            }
            serve(scenario, dir, &mut rx, &mut tx);
        }
    }
    // Linger, so the host sees what was sent before the pipe closes.
    std::thread::sleep(Duration::from_millis(200));
}

fn raw(tx: &mut impl Write, header_len: u32, body_len: u32, header: &[u8]) {
    let _ = tx.write_all(&header_len.to_le_bytes());
    let _ = tx.write_all(&body_len.to_le_bytes());
    let _ = tx.write_all(header);
    let _ = tx.flush();
}

/// After the handshake: answer the host's first run request the scenario's way.
fn serve(scenario: &str, dir: &Path, rx: &mut impl Read, tx: &mut io::StdoutLock<'_>) {
    loop {
        let Ok(Frame { msg, .. }) = read_frame::<HostMsg>(rx) else {
            return;
        };
        let id = match msg {
            HostMsg::Eval { id, .. }
            | HostMsg::RunModule { id, .. }
            | HostMsg::RunCode { id, .. }
            | HostMsg::Shell { id, .. } => id,
            HostMsg::Shutdown {} => return,
            _ => continue,
        };
        let host_file = dir.join("canary.txt").display().to_string();
        let report = match scenario {
            // Die mid-run, as a worker does on a memory fault or a blocked system call.
            "crash" => std::process::abort(),
            "read-host-files" => calls(
                rx,
                tx,
                vec![
                    Call::ReadFile {
                        path: host_file.clone(),
                    },
                    Call::ReadFile {
                        path: "/../../../../etc/passwd".into(),
                    },
                    Call::ReadFile {
                        path: "/proc/self/environ".into(),
                    },
                    Call::ReadFile {
                        path: format!("/workspace/../../..{host_file}"),
                    },
                    Call::ReadFile {
                        path: "/workspace/a\0/../../etc/passwd".into(),
                    },
                    Call::ReadDir { path: "/".into() },
                    Call::Stat {
                        path: host_file.clone(),
                    },
                    Call::LoadModule {
                        path: host_file.clone(),
                    },
                    Call::Resolve {
                        specifier: host_file.clone(),
                        referrer: "/etc/".into(),
                        mode: ResolveMode::Require,
                    },
                ],
            ),
            "write-outside" => calls(
                rx,
                tx,
                vec![
                    Call::WriteFile {
                        path: dir.join("escaped.txt").display().to_string(),
                        mode: WriteMode::Truncate,
                    },
                    Call::WriteFile {
                        path: "/../../../tmp/trz-forged-escaped".into(),
                        mode: WriteMode::Truncate,
                    },
                    Call::WriteFile {
                        path: host_file.clone(),
                        mode: WriteMode::Truncate,
                    },
                    Call::Mkdir {
                        path: "/tmp/trz-forged-dir".into(),
                        recursive: true,
                    },
                ],
            ),
            "wrong-id" => {
                done(tx, id + 1000, b"", 0, 0, 0);
                continue;
            }
            "lying-sizes" => {
                done(tx, id, b"abc", u64::MAX, u64::MAX - 1, u64::MAX);
                continue;
            }
            "flood" => loop {
                if write_frame(
                    tx,
                    &WorkerMsg::Call {
                        id: 1,
                        call: Call::Stat { path: "/".into() },
                    },
                    &[],
                )
                .is_err()
                    || read_frame::<HostMsg>(rx).is_err()
                {
                    return;
                }
            },
            "silent" => loop {
                std::thread::sleep(Duration::from_secs(3600));
            },
            other => panic!("unknown scenario {other}"),
        };
        done(tx, id, report.as_bytes(), report.len() as u64, 0, 0);
    }
}

/// Make each call (writes carry "x"); a report of every reply, bodies as text.
fn calls(rx: &mut impl Read, tx: &mut io::StdoutLock<'_>, calls: Vec<Call>) -> String {
    let mut report = String::new();
    for (n, call) in calls.into_iter().enumerate() {
        let body: &[u8] = if matches!(call, Call::WriteFile { .. }) {
            b"x"
        } else {
            b""
        };
        if write_frame(
            tx,
            &WorkerMsg::Call {
                id: n as u64 + 1,
                call,
            },
            body,
        )
        .is_err()
        {
            break;
        }
        match read_frame::<HostMsg>(rx) {
            Ok(Frame { msg, body }) => {
                report.push_str(&format!("{msg:?} {}\n", String::from_utf8_lossy(&body)));
            }
            Err(e) => {
                report.push_str(&format!("error {e}\n"));
                break;
            }
        }
    }
    report
}

fn done(tx: &mut impl Write, id: u64, body: &[u8], stdout_bytes: u64, out: u64, err: u64) {
    let _ = write_frame(
        tx,
        &WorkerMsg::EvalDone {
            id,
            result: Ok(serde_json::Value::from(0)),
            stdout_bytes,
            stdout_dropped: out,
            stderr_dropped: err,
        },
        body,
    );
}
