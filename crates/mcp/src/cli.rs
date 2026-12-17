//! `trapezium mcp`: the command both packages ship. The Python console script and the npm bin
//! pass their arguments and package directory to [`main`], so the two can't differ.

use std::path::{Path, PathBuf};

use rmcp::ServiceExt;
use trapezium_core::config;
use trapezium_core::sandbox::{Runtime, Sandbox};
use trapezium_tools::{HostAccess, Toolset};

use crate::Server;

const USAGE: &str = "\
Usage: trapezium mcp [options]

Start an MCP server on stdin and stdout. Each connection gets its own sandbox.

Options:
  --config <file>     Sandbox options as JSON, the same as Sandbox() takes
  --allow-read <dir>  Let import_file copy files from this folder (repeatable)
  --output <dir>      Let save_file write files into this folder
  -h, --help          Show this help
  -V, --version       Show the version

Docs: https://trapezium-sandbox.github.io/docs/integrations/mcp
";

/// What the command line asked for.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub config: Option<PathBuf>,
    pub allow_read: Vec<PathBuf>,
    pub output: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Mcp(Options),
    Help,
    Version,
}

/// Run the command line: `args` without the program name; `package_dir` is the installed package,
/// where the runtime is. Returns the exit code. Help and the version go to stdout; errors go to
/// stderr, since the server's stdout is the protocol.
#[must_use]
pub fn main(args: Vec<String>, package_dir: Option<&Path>) -> i32 {
    match parse(&args) {
        Ok(Command::Help) => {
            print!("{USAGE}");
            0
        }
        Ok(Command::Version) => {
            println!("trapezium {}", trapezium_core::VERSION);
            0
        }
        Ok(Command::Mcp(options)) => match serve_stdio(&options, package_dir) {
            Ok(()) => 0,
            Err(message) => {
                eprintln!("trapezium mcp: {message}");
                1
            }
        },
        Err(message) => {
            eprintln!("trapezium: {message}\n\n{USAGE}");
            2
        }
    }
}

fn parse(args: &[String]) -> Result<Command, String> {
    let mut args = args.iter();
    match args.next().map(String::as_str) {
        Some("mcp") => {}
        Some("-h" | "--help" | "help") | None => return Ok(Command::Help),
        Some("-V" | "--version") => return Ok(Command::Version),
        Some(other) => return Err(format!("unknown command {other:?}")),
    }
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next().cloned())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--config" => options.config = Some(PathBuf::from(value()?)),
            "--allow-read" => options.allow_read.push(PathBuf::from(value()?)),
            "--output" => options.output = Some(PathBuf::from(value()?)),
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    Ok(Command::Mcp(options))
}

/// Set up the sandbox and tools as `options` say. Kept apart from serving so it can be tested.
///
/// # Errors
///
/// An unreadable or invalid config file, a folder that can't be used, or a sandbox that can't
/// start (no runtime, no lockdown), in words for the person who started the server.
pub fn prepare(options: &Options, package_dir: Option<&Path>) -> Result<Server, String> {
    let json = match &options.config {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| format!("couldn't read {}: {e}", path.display()))?,
        None => "{}".to_owned(),
    };
    let config = config::resolve(&json).map_err(|e| {
        let at = if e.path.is_empty() {
            String::new()
        } else {
            format!(" at {}", e.path)
        };
        format!("the config is invalid{at}: {}", e.message)
    })?;
    let host =
        HostAccess::new(&options.allow_read, options.output.as_ref()).map_err(|e| e.to_string())?;
    let runtime = Runtime::locate(package_dir).map_err(|e| e.message)?;
    let sandbox = Sandbox::new(config, runtime).map_err(|e| e.message)?;
    Ok(Server::new(sandbox, Toolset::with_host_access(host)))
}

fn serve_stdio(options: &Options, package_dir: Option<&Path>) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("couldn't start: {e}"))?;
    runtime.block_on(async {
        let package_dir = package_dir.map(Path::to_path_buf);
        let options = Options {
            config: options.config.clone(),
            allow_read: options.allow_read.clone(),
            output: options.output.clone(),
        };
        // Starting the sandbox waits for its worker.
        let server = tokio::task::spawn_blocking(move || prepare(&options, package_dir.as_deref()))
            .await
            .map_err(|e| e.to_string())??;
        let running = server
            .serve(rmcp::transport::stdio_pipes())
            .await
            .map_err(|e| format!("the connection failed: {e}"))?;
        running.waiting().await.map_err(|e| e.to_string())?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn options_parse() {
        assert_eq!(
            parse(&args(&[
                "mcp",
                "--config",
                "c.json",
                "--allow-read",
                "a",
                "--allow-read=b",
                "--output=out"
            ])),
            Ok(Command::Mcp(Options {
                config: Some("c.json".into()),
                allow_read: vec!["a".into(), "b".into()],
                output: Some("out".into()),
            }))
        );
        assert_eq!(parse(&args(&["mcp"])), Ok(Command::Mcp(Options::default())));
        assert_eq!(parse(&args(&[])), Ok(Command::Help));
        assert_eq!(parse(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["mcp", "--help"])), Ok(Command::Help));
        assert!(
            parse(&args(&["serve"]))
                .unwrap_err()
                .contains("unknown command")
        );
        assert!(
            parse(&args(&["mcp", "--nope"]))
                .unwrap_err()
                .contains("unknown option")
        );
        assert!(
            parse(&args(&["mcp", "--output"]))
                .unwrap_err()
                .contains("needs a value")
        );
    }

    #[test]
    fn help_and_version_exit_cleanly() {
        assert_eq!(main(args(&["--help"]), None), 0);
        assert_eq!(main(args(&["-V"]), None), 0);
        assert_eq!(main(args(&["mcp", "--bad"]), None), 2);
    }

    #[test]
    fn setup_errors_are_readable() {
        let tmp = tempfile::tempdir().unwrap();
        let bad = tmp.path().join("bad.json");
        std::fs::write(&bad, r#"{"limits": {"timeout": 5}}"#).unwrap();
        let options = |config: &Path| Options {
            config: Some(config.to_owned()),
            ..Options::default()
        };
        let err = prepare(&options(&bad), None).unwrap_err();
        assert!(
            err.starts_with("the config is invalid at limits.timeout"),
            "{err}"
        );
        let err = prepare(&options(&tmp.path().join("missing.json")), None).unwrap_err();
        assert!(err.starts_with("couldn't read"), "{err}");
        let err = prepare(
            &Options {
                allow_read: vec![tmp.path().join("nope")],
                ..Options::default()
            },
            None,
        )
        .unwrap_err();
        assert!(err.contains("nope"), "{err}");
    }
}
