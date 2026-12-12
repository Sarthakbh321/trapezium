//! The shell thread over a VFS (served by the core's real host-call handler) with a fake host
//! command. No worker, network or real clock involved (bashkit's own timeout is only ever zero or
//! far away here).

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use pretty_assertions::assert_eq;
use trapezium_ipc::{Call, CallError, Reply};
use trapezium_shell::{
    CommandCall, CommandOutput, Host, Outcome, Output, ShellError, ShellOptions, ShellThread,
};
use trapezium_vfs::Vfs;

struct TestHost {
    vfs: Vfs,
    calls: Vec<CommandCall>,
    /// `stop` makes the host command stop the script.
    stop: bool,
    /// What the host says its commands took that the time limit doesn't count.
    untimed: Duration,
}

impl Host for TestHost {
    fn call(&mut self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        trapezium_core::calls::serve(&mut self.vfs, call, body)
    }

    fn untimed(&self) -> Duration {
        self.untimed
    }

    fn command(&mut self, call: CommandCall) -> Option<Outcome> {
        if self.stop {
            return None;
        }
        // `python run <cmd> [args]`: hand over to `<cmd>`, with `node_modules/.bin` on `PATH`.
        if call.argv.get(1).is_some_and(|a| a == "run") {
            return Some(Outcome::Run {
                argv: call.argv[2..].to_vec(),
                env: vec![
                    (
                        "PATH".into(),
                        "/workspace/node_modules/.bin:/usr/bin".into(),
                    ),
                    ("GREETING".into(), "hi".into()),
                ],
                cwd: None,
            });
        }
        let stdout = format!(
            "argv={:?} stdin={:?} cwd={} STAGE={:?}\n",
            call.argv,
            String::from_utf8_lossy(&call.stdin),
            call.cwd,
            call.env.get("STAGE"),
        );
        // A host command sees, and can change, the same files.
        self.vfs
            .write("/workspace/from-host.txt", b"host\n".to_vec())
            .ok()?;
        self.calls.push(call);
        Some(Outcome::Done(CommandOutput {
            stdout: stdout.into_bytes(),
            stderr: Vec::new(),
            exit_code: 3,
        }))
    }
}

struct Session {
    thread: ShellThread,
    options: ShellOptions,
}

impl Session {
    fn run(&self, host: &mut TestHost, script: &str) -> Result<Output, ShellError> {
        self.thread.run(script, &[], &self.options, host)
    }
}

fn setup(timeout: Duration) -> (Session, TestHost) {
    let mut vfs = Vfs::new();
    vfs.create_dir_all("/workspace").unwrap();
    vfs.create_dir_all("/tmp").unwrap();
    let options = ShellOptions {
        cwd: "/workspace".into(),
        env: vec![("HOME".into(), "/workspace".into())],
        commands: vec!["python".into()],
        timeout,
        output_bytes: 1 << 20,
        fixed_epoch: Some(946_684_800),
    };
    let session = Session {
        thread: ShellThread::spawn().unwrap(),
        options,
    };
    (
        session,
        TestHost {
            vfs,
            calls: Vec::new(),
            stop: false,
            untimed: Duration::ZERO,
        },
    )
}

fn run(shell: &mut Session, host: &mut TestHost, script: &str) -> Output {
    shell.run(host, script).unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn scripts_read_and_write_the_sandbox_filesystem() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    host.vfs
        .write(
            "/workspace/app.log",
            b"x ERROR db\nx INFO ok\nx ERROR db\nx ERROR disk\n".to_vec(),
        )
        .unwrap();
    let out = run(
        &mut shell,
        &mut host,
        "grep ERROR app.log | cut -d' ' -f2- | sort | uniq -c | sort -rn > counts.txt && mkdir -p out/deep && cp counts.txt out/deep/ && ls out/deep",
    );
    assert_eq!((stdout(&out), out.exit_code), ("counts.txt\n".into(), 0));
    let counts = String::from_utf8(
        host.vfs
            .read("/workspace/out/deep/counts.txt")
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(counts, "      2 ERROR db\n      1 ERROR disk\n");
}

#[test]
fn the_working_directory_and_exports_carry_over() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    run(
        &mut shell,
        &mut host,
        "mkdir -p src/app && cd src/app && export STAGE=dev; f() { echo \"f:$1\"; }",
    );
    let out = run(&mut shell, &mut host, "pwd; echo $STAGE; f x");
    assert_eq!(stdout(&out), "/workspace/src/app\ndev\nf:x\n");
}

#[test]
fn host_commands_get_arguments_stdin_cwd_and_env() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    let out = run(
        &mut shell,
        &mut host,
        "mkdir d && cd d && export STAGE=dev && echo hi | python main.py --flag; echo \"exit $?\"; cat ../from-host.txt",
    );
    assert_eq!(
        stdout(&out),
        "argv=[\"python\", \"main.py\", \"--flag\"] stdin=\"hi\\n\" cwd=/workspace/d STAGE=Some(\"dev\")\nexit 3\nhost\n"
    );
    assert_eq!(host.calls.len(), 1);
}

#[test]
fn host_commands_can_hand_over_to_another_command() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    // A package command: found on `PATH` (files in `node_modules/.bin` are executable), run as a
    // script, with the variables and stdin of the hand-over.
    host.vfs
        .create_dir_all("/workspace/node_modules/.bin")
        .unwrap();
    host.vfs
        .write(
            "/workspace/node_modules/.bin/tool",
            b"#!/bin/sh\necho \"tool $GREETING $*\"\ncat\nexit 4\n".to_vec(),
        )
        .unwrap();
    let out = run(
        &mut shell,
        &mut host,
        "echo piped | python run tool a 'b c'; echo \"exit $? ${GREETING:-unset}\"; python run bash -c 'echo $GREETING' | tr a-z A-Z",
    );
    assert_eq!(stdout(&out), "tool hi a b c\npiped\nexit 4 unset\nHI\n");
    // A file elsewhere isn't executable.
    host.vfs
        .write("/workspace/tool.sh", b"echo no\n".to_vec())
        .unwrap();
    let out = run(&mut shell, &mut host, "./tool.sh; echo \"exit $?\"");
    assert!(stdout(&out).ends_with("exit 126\n"), "{out:?}");
    assert!(host.calls.is_empty());
}

#[test]
fn a_host_that_stops_ends_the_script() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    host.stop = true;
    let err = shell.run(
        &mut host,
        "echo before > before.txt; python x.py; echo after > after.txt",
    );
    assert!(matches!(err, Err(ShellError::Stopped)), "{err:?}");
    assert!(host.vfs.exists("/workspace/before.txt"));
    assert!(!host.vfs.exists("/workspace/after.txt"));
    // The session is still usable.
    host.stop = false;
    assert_eq!(run(&mut shell, &mut host, "echo ok").exit_code, 0);
}

#[test]
fn errors_are_exit_codes_like_bash() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    let out = run(&mut shell, &mut host, "if then fi");
    assert_eq!(out.exit_code, 2, "{out:?}");
    assert!(stdout(&out).is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("syntax error"),
        "{out:?}"
    );
    let out = run(&mut shell, &mut host, "cat missing.txt");
    assert_ne!(out.exit_code, 0);
    let out = run(&mut shell, &mut host, "while true; do :; done");
    assert_ne!(out.exit_code, 0, "the loop limit stops an endless loop");
}

#[test]
fn the_filesystem_limits_hold() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    host.vfs.set_limits(trapezium_vfs::Limits {
        max_bytes: 10,
        max_files: 100,
    });
    let out = run(&mut shell, &mut host, "echo 0123456789abcdef > big.txt");
    assert_ne!(out.exit_code, 0, "{out:?}");
    assert!(!host.vfs.exists("/workspace/big.txt") || host.vfs.total_bytes() <= 10);
}

#[test]
fn a_zero_timeout_stops_the_script() {
    let (shell, mut host) = setup(Duration::ZERO);
    let err = shell.run(&mut host, "echo hi; sleep 1; echo there");
    assert!(matches!(err, Err(ShellError::Timeout(_))), "{err:?}");
}

/// Time the host says it spent starting an interpreter isn't counted, so a script under a zero limit
/// runs on while that time lasts. The timed-out run's session is gone: the next run starts anew.
#[test]
fn time_the_host_reports_as_untimed_isnt_counted() {
    let (shell, mut host) = setup(Duration::ZERO);
    let out = shell.run(&mut host, "cd /tmp && python; sleep 0.01");
    assert!(matches!(out, Err(ShellError::Timeout(_))), "{out:?}");
    host.untimed = Duration::from_secs(600);
    let out = shell
        .run(&mut host, "python; sleep 0.01; pwd; echo after")
        .unwrap();
    assert!(stdout(&out).ends_with("/workspace\nafter\n"), "{out:?}");
}

#[test]
fn paths_outside_the_tree_stay_inside() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    let out = run(
        &mut shell,
        &mut host,
        "cd /../../.. && pwd && cat /etc/passwd",
    );
    let text = stdout(&out);
    assert!(text.starts_with("/\n"), "{text}");
    // bashkit's system files are synthetic and read-only, and never written to the VFS.
    assert!(!text.contains("root:"), "{text}");
    assert!(!host.vfs.exists("/etc"));
    let out = run(&mut shell, &mut host, "echo x > /etc/passwd");
    assert_ne!(out.exit_code, 0);
}

#[test]
fn every_file_operation_goes_through_the_host() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    let out = run(
        &mut shell,
        &mut host,
        "mkdir -p a/b && mkdir a/c && echo x > a/f && echo y >> a/f && cp a/f a/g && mv a/g a/b/h \
         && touch -d '2001-02-03 00:00:00' a/f && chmod 600 a/f && ls a && ls -l a/b | grep -c h",
    );
    assert_eq!(
        (stdout(&out), out.exit_code),
        ("b\nc\nf\n1\n".into(), 0),
        "{out:?}"
    );
    assert_eq!(
        host.vfs.read("/workspace/a/b/h").unwrap().as_ref(),
        b"x\ny\n"
    );
    assert_eq!(
        host.vfs.metadata("/workspace/a/f").unwrap().modified_ms,
        981_158_400_000
    );
    let out = run(
        &mut shell,
        &mut host,
        "ln -s a/f link; echo \"ln $?\"; chmod 600 nope; echo \"chmod $?\"",
    );
    assert_eq!(stdout(&out), "ln 1\nchmod 1\n", "{out:?}");
    let out = run(
        &mut shell,
        &mut host,
        "rmdir a/b; echo \"rmdir $?\"; rm a/f && rmdir a/c && rm -r a/b && ls a | wc -l; [ -e a/f ] || echo gone",
    );
    assert_eq!(stdout(&out), "rmdir 1\n0\ngone\n", "{out:?}");
    assert!(host.vfs.exists("/workspace/a"));
    assert!(!host.vfs.exists("/workspace/a/b"));
}

/// What `zip` writes is a real zip archive (bashkit's own command writes a format only it reads).
#[test]
fn zip_writes_real_archives_and_unzip_reads_them() {
    use std::io::{Cursor, Read, Write};

    let (mut shell, mut host) = setup(Duration::from_secs(600));
    let out = run(
        &mut shell,
        &mut host,
        "mkdir -p site/css && printf 'body{}%.0s' $(seq 50) > site/css/a.css && echo hi > site/index.html && zip -r site site",
    );
    assert_eq!(out.exit_code, 0, "{out:?}");
    assert_eq!(
        stdout(&out),
        "  adding: site/ (stored 0%)\n  adding: site/css/ (stored 0%)\n  adding: site/css/a.css (deflated 91%)\n  adding: site/index.html (stored 0%)\n"
    );
    let bytes = host.vfs.read("/workspace/site.zip").unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let names: Vec<String> = archive
        .file_names()
        .map(|n| n.unwrap().into_owned())
        .collect();
    assert_eq!(
        names,
        ["site/", "site/css/", "site/css/a.css", "site/index.html"]
    );
    let mut text = String::new();
    archive
        .by_name("site/index.html")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "hi\n");

    // Adding to an existing archive replaces what's named again and keeps the rest.
    let out = run(
        &mut shell,
        &mut host,
        "echo changed > site/index.html && zip -q site.zip site/index.html && unzip -p site.zip site/index.html && unzip -l site.zip | tail -n 1",
    );
    assert_eq!(
        stdout(&out),
        "changed\n      308                     4 files\n"
    );

    // An archive made elsewhere (deflated, nested) extracts, lists and pipes.
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    w.start_file("export/orders.csv", deflated).unwrap();
    w.write_all(b"id,total\n1,19.99\n").unwrap();
    w.start_file("export/notes/todo.md", deflated).unwrap();
    w.write_all(b"- refunds\n").unwrap();
    host.vfs
        .write("/workspace/export.zip", w.finish().unwrap().into_inner())
        .unwrap();
    let out = run(
        &mut shell,
        &mut host,
        "unzip -o export.zip -d out && cat out/export/orders.csv && unzip -q -o export.zip",
    );
    assert_eq!(
        stdout(&out),
        "Archive:  export.zip\n  inflating: out/export/orders.csv\n  inflating: out/export/notes/todo.md\nid,total\n1,19.99\n"
    );
    assert!(host.vfs.exists("/workspace/export/notes/todo.md"));
}

/// Entries that would land outside the destination are skipped, with a warning and exit 1.
#[test]
fn unzip_keeps_every_entry_inside_the_destination() {
    use std::io::{Cursor, Write};

    let (mut shell, mut host) = setup(Duration::from_secs(600));
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for name in ["ok.txt", "../escape.txt", "/abs.txt", "a/../../up.txt"] {
        w.start_file(name, options).unwrap();
        w.write_all(b"x").unwrap();
    }
    host.vfs.create_dir_all("/workspace/in").unwrap();
    host.vfs
        .write("/workspace/in/evil.zip", w.finish().unwrap().into_inner())
        .unwrap();
    let out = run(&mut shell, &mut host, "cd in && unzip -q evil.zip");
    assert_eq!(out.exit_code, 1, "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    for name in ["../escape.txt", "/abs.txt", "a/../../up.txt"] {
        assert!(err.contains(&format!("skipped \"{name}\"")), "{err}");
    }
    assert!(host.vfs.exists("/workspace/in/ok.txt"));
    for path in [
        "/workspace/escape.txt",
        "/abs.txt",
        "/workspace/up.txt",
        "/workspace/in/abs.txt",
    ] {
        assert!(!host.vfs.exists(path), "{path}");
    }
}

#[test]
fn output_past_the_limit_is_cut_and_flagged() {
    let (mut shell, mut host) = setup(Duration::from_secs(600));
    shell.options.output_bytes = 1024;
    let out = run(&mut shell, &mut host, "yes x | head -c 5001");
    assert_eq!(out.stdout.len(), 1024);
    assert!(out.stdout_truncated, "stdout wasn't flagged as truncated");
    let out = run(&mut shell, &mut host, "echo short");
    assert!(!out.stdout_truncated);
}
