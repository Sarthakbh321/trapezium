//! `zip` and `unzip` that write and read real zip archives (bashkit's own write a format only
//! they read). Options and messages follow Info-ZIP's, which agents expect. Files go through the
//! shell's filesystem, so they are host calls like every other file access, and every extracted
//! path stays inside the destination: entries that would leave it (`..`, absolute names) are
//! skipped.

use std::collections::BTreeSet;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bashkit::{Builtin, BuiltinContext, ExecResult, FileSystem, async_trait};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// The most one extracted entry may hold in memory before it's written; a larger one is refused,
/// so a small archive that inflates hugely (a zip bomb) fails rather than exhausting memory.
const ENTRY_LIMIT: u64 = 512 << 20;

/// Info-ZIP's exit codes.
const EXIT_WARNING: i32 = 1;
const EXIT_FORMAT: i32 = 3;
const EXIT_BAD_OPTIONS: i32 = 16;
const EXIT_NOT_FOUND: i32 = 12;

type FsResult<T> = bashkit::Result<T>;

/// `zip [-r] [-q] [-j] [-0..-9] archive[.zip] file...`
pub(crate) struct Zip;

/// `unzip [-l] [-o|-n] [-q] [-j] [-p] [-d dir] archive[.zip] [member...]`
pub(crate) struct Unzip;

fn resolve(cwd: &Path, arg: &str) -> PathBuf {
    let joined = if arg.starts_with('/') {
        PathBuf::from(arg)
    } else {
        cwd.join(arg)
    };
    // Lexical normalization, as the VFS does: `..` can't climb above `/`.
    let mut out = PathBuf::from("/");
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            _ => {}
        }
    }
    out
}

/// A name as an archive stores it: relative, `/`-separated, no `.` components.
fn entry_name(arg: &str) -> String {
    arg.split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn zip_time(t: SystemTime) -> DateTime {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .cast_signed();
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    let parts = (
        u16::try_from(y).unwrap_or(1980),
        u8::try_from(m).unwrap_or(1),
        u8::try_from(d).unwrap_or(1),
        u8::try_from(rem / 3600).unwrap_or(0),
        u8::try_from(rem % 3600 / 60).unwrap_or(0),
        u8::try_from(rem % 60).unwrap_or(0),
    );
    // Zip times start in 1980.
    DateTime::from_date_and_time(parts.0, parts.1, parts.2, parts.3, parts.4, parts.5)
        .unwrap_or_default()
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// A file or directory to add, in the order the arguments name them.
struct Input {
    name: String,
    path: PathBuf,
    dir: bool,
    modified: SystemTime,
}

/// Directories first, then their contents in name order, as `zip -r` walks them.
async fn collect(
    fs: &Arc<dyn FileSystem>,
    path: &Path,
    name: String,
    out: &mut Vec<Input>,
) -> FsResult<()> {
    let meta = fs.stat(path).await?;
    let dir = meta.file_type.is_dir();
    if !dir && !meta.file_type.is_file() {
        return Ok(());
    }
    out.push(Input {
        name: if dir && !name.is_empty() {
            format!("{name}/")
        } else {
            name.clone()
        },
        path: path.to_path_buf(),
        dir,
        modified: meta.modified,
    });
    if dir {
        let mut entries = fs.read_dir(path).await?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for e in entries {
            let child = if name.is_empty() {
                e.name.clone()
            } else {
                format!("{name}/{}", e.name)
            };
            Box::pin(collect(fs, &path.join(&e.name), child, out)).await?;
        }
    }
    Ok(())
}

fn deflated_percent(data: &[u8], level: u32) -> Option<u64> {
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(level));
    enc.write_all(data).ok()?;
    let compressed = enc.finish().ok()?.len() as u64;
    let size = data.len() as u64;
    (compressed < size).then(|| (size - compressed) * 100 / size)
}

fn usage_error(command: &str, message: &str) -> ExecResult {
    ExecResult::err(format!("{command} error: {message}\n"), EXIT_BAD_OPTIONS)
}

#[async_trait]
impl Builtin for Zip {
    async fn execute(&self, ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        let (mut recurse, mut quiet, mut junk, mut level) = (false, false, false, 6u32);
        let mut operands = Vec::new();
        for arg in ctx.args {
            match arg.as_str() {
                a if a.starts_with('-') && a.len() > 1 && operands.is_empty() => {
                    for flag in a[1..].chars() {
                        match flag {
                            'r' | 'R' => recurse = true,
                            'q' => quiet = true,
                            'j' => junk = true,
                            'y' | 'X' | 'D' | 'o' => {}
                            d if d.is_ascii_digit() => level = d.to_digit(10).unwrap_or(6),
                            other => {
                                return Ok(usage_error(
                                    "zip",
                                    &format!("Invalid command arguments (no such option: {other})"),
                                ));
                            }
                        }
                    }
                }
                _ => operands.push(arg.clone()),
            }
        }
        let Some((archive_arg, files)) = operands.split_first() else {
            return Ok(usage_error("zip", "Nothing to do!"));
        };
        let has_ext = Path::new(archive_arg).extension().is_some();
        let archive_arg = if has_ext {
            archive_arg.clone()
        } else {
            format!("{archive_arg}.zip")
        };
        let archive_path = resolve(ctx.cwd, &archive_arg);
        if files.is_empty() {
            return Ok(usage_error("zip", "Nothing to do!"));
        }

        let mut inputs = Vec::new();
        let mut stderr = String::new();
        for file in files {
            let path = resolve(ctx.cwd, file);
            match ctx.fs.stat(&path).await {
                Ok(meta) if meta.file_type.is_dir() && !recurse => {
                    // Without -r, zip adds the directory entry alone.
                    inputs.push(Input {
                        name: format!("{}/", entry_name(file)),
                        path,
                        dir: true,
                        modified: meta.modified,
                    });
                }
                Ok(_) => collect(&ctx.fs, &path, entry_name(file), &mut inputs).await?,
                Err(_) => stderr.push_str(&format!("\tzip warning: name not matched: {file}\n")),
            }
        }
        // Never the archive itself (`zip -r out.zip .`), and no empty names (`.` itself).
        inputs.retain(|i| i.path != archive_path && !i.name.is_empty() && i.name != "/");
        if junk {
            inputs.retain(|i| !i.dir);
            for i in &mut inputs {
                i.name = i.name.rsplit('/').next().unwrap_or_default().to_owned();
            }
        }
        if inputs.is_empty() {
            stderr.push_str("\nzip error: Nothing to do!\n");
            return Ok(ExecResult::err(stderr, EXIT_NOT_FOUND));
        }

        // An existing archive is updated: entries named again are replaced, the rest kept.
        let existing = match ctx.fs.read_file(&archive_path).await {
            Ok(bytes) => match ZipArchive::new(Cursor::new(bytes)) {
                Ok(a) => Some(a),
                Err(e) => {
                    return Ok(ExecResult::err(
                        format!("zip error: {archive_arg} is not a valid zip archive: {e}\n"),
                        EXIT_FORMAT,
                    ));
                }
            },
            Err(_) => None,
        };
        let replacing: BTreeSet<&str> = inputs.iter().map(|i| i.name.as_str()).collect();
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let mut kept = BTreeSet::new();
        if let Some(mut old) = existing {
            for n in 0..old.len() {
                let file = old.by_index(n).map_err(io_error)?;
                let name = file.name().map_err(io_error)?.into_owned();
                if !replacing.contains(name.as_str()) {
                    writer.raw_copy_file(file).map_err(io_error)?;
                } else {
                    kept.insert(name);
                }
            }
        }

        let mut stdout = String::new();
        let mut seen = BTreeSet::new();
        for input in &inputs {
            if !seen.insert(input.name.clone()) {
                continue;
            }
            let verb = if kept.contains(&input.name) {
                "updating"
            } else {
                "  adding"
            };
            let options = SimpleFileOptions::default().last_modified_time(zip_time(input.modified));
            if input.dir {
                writer
                    .add_directory(input.name.as_str(), options)
                    .map_err(io_error)?;
                stdout.push_str(&format!("{verb}: {} (stored 0%)\n", input.name));
                continue;
            }
            let data = ctx.fs.read_file(&input.path).await?;
            let percent = (level > 0)
                .then(|| deflated_percent(&data, level))
                .flatten();
            let options = match percent {
                Some(_) => options
                    .compression_method(CompressionMethod::Deflated)
                    .compression_level(Some(i64::from(level))),
                None => options.compression_method(CompressionMethod::Stored),
            };
            writer
                .start_file(input.name.as_str(), options)
                .map_err(io_error)?;
            writer.write_all(&data).map_err(io_error)?;
            match percent {
                Some(p) => stdout.push_str(&format!("{verb}: {} (deflated {p}%)\n", input.name)),
                None => stdout.push_str(&format!("{verb}: {} (stored 0%)\n", input.name)),
            }
        }
        let bytes = writer.finish().map_err(io_error)?.into_inner();
        ctx.fs.write_file(&archive_path, &bytes).await?;
        Ok(ExecResult {
            stdout: if quiet { String::new() } else { stdout }.into(),
            stderr: stderr.into(),
            exit_code: 0,
            ..ExecResult::default()
        })
    }
}

fn io_error(e: impl std::fmt::Display) -> bashkit::Error {
    bashkit::Error::Execution(format!("zip: {e}"))
}

#[allow(clippy::struct_excessive_bools)]
struct UnzipOptions {
    list: bool,
    overwrite: Option<bool>,
    quiet: bool,
    junk: bool,
    pipe: bool,
    dest: Option<String>,
    archive: String,
    members: Vec<String>,
}

fn parse_unzip(args: &[String]) -> Result<UnzipOptions, String> {
    let mut o = UnzipOptions {
        list: false,
        overwrite: None,
        quiet: false,
        junk: false,
        pipe: false,
        dest: None,
        archive: String::new(),
        members: Vec::new(),
    };
    let mut rest = args.iter();
    let mut operands = Vec::new();
    while let Some(arg) = rest.next() {
        if arg == "-d" {
            o.dest = Some(
                rest.next()
                    .cloned()
                    .ok_or_else(|| "-d needs a directory".to_owned())?,
            );
        } else if arg.starts_with('-') && arg.len() > 1 {
            for flag in arg[1..].chars() {
                match flag {
                    'l' | 'v' | 'Z' => o.list = true,
                    'o' => o.overwrite = Some(true),
                    'n' => o.overwrite = Some(false),
                    'q' => o.quiet = true,
                    'j' => o.junk = true,
                    'p' | 'c' => o.pipe = true,
                    'a' | 'b' | 'X' | 'D' | 'u' | 'f' | 'U' => {}
                    other => {
                        return Err(format!("no such option: -{other}"));
                    }
                }
            }
        } else {
            operands.push(arg.clone());
        }
    }
    let mut operands = operands.into_iter();
    o.archive = operands
        .next()
        .ok_or_else(|| "no archive given".to_owned())?;
    o.members = operands.collect();
    Ok(o)
}

fn date_time(t: Option<DateTime>) -> String {
    t.map_or_else(
        || "01-01-1980 00:00".to_owned(),
        |t| {
            format!(
                "{:02}-{:02}-{} {:02}:{:02}",
                t.month(),
                t.day(),
                t.year(),
                t.hour(),
                t.minute()
            )
        },
    )
}

/// The path an entry extracts to under `dest`, or `None` if it would leave it.
fn safe_target(dest: &Path, name: &str, junk: bool) -> Option<PathBuf> {
    if name.starts_with('/') || name.contains('\\') {
        return None;
    }
    let mut out = dest.to_path_buf();
    let parts: Vec<&str> = name
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.contains(&"..") {
        return None;
    }
    let parts = if junk {
        parts.last().copied().into_iter().collect()
    } else {
        parts
    };
    for p in parts {
        out.push(p);
    }
    Some(out)
}

#[async_trait]
impl Builtin for Unzip {
    async fn execute(&self, ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        let o = match parse_unzip(ctx.args) {
            Ok(o) => o,
            Err(message) => return Ok(usage_error("unzip", &message)),
        };
        let mut archive_path = resolve(ctx.cwd, &o.archive);
        let mut bytes = ctx.fs.read_file(&archive_path).await;
        if bytes.is_err() && Path::new(&o.archive).extension().is_none() {
            archive_path = resolve(ctx.cwd, &format!("{}.zip", o.archive));
            bytes = ctx.fs.read_file(&archive_path).await;
        }
        let Ok(bytes) = bytes else {
            return Ok(ExecResult::err(
                format!(
                    "unzip:  cannot find or open {0}, {0}.zip or {0}.ZIP.\n",
                    o.archive
                ),
                9,
            ));
        };
        let mut archive = match ZipArchive::new(Cursor::new(bytes)) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ExecResult::err(
                    format!(
                        "  End-of-central-directory signature not found. {} is not a zip archive ({e}).\n",
                        o.archive
                    ),
                    9,
                ));
            }
        };
        let wanted = |name: &str| o.members.is_empty() || o.members.iter().any(|m| m == name);
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr = String::new();
        let mut exit_code = 0;
        let header = format!("Archive:  {}\n", o.archive);

        if o.list {
            stdout.extend(header.as_bytes());
            stdout.extend(
                b"  Length      Date    Time    Name\n---------  ---------- -----   ----\n",
            );
            let (mut total, mut count) = (0u64, 0u64);
            for n in 0..archive.len() {
                let file = archive.by_index(n).map_err(io_error)?;
                let name = file.name().map_err(io_error)?.into_owned();
                if !wanted(&name) {
                    continue;
                }
                total += file.size();
                count += 1;
                stdout.extend(
                    format!(
                        "{:>9}  {}   {name}\n",
                        file.size(),
                        date_time(file.last_modified())
                    )
                    .as_bytes(),
                );
            }
            let files = if count == 1 { "file" } else { "files" };
            stdout.extend(
                format!(
                    "---------                     -------\n{total:>9}                     {count} {files}\n"
                )
                .as_bytes(),
            );
            return Ok(ExecResult::ok_bytes(stdout));
        }

        let dest = o
            .dest
            .as_deref()
            .map_or_else(|| ctx.cwd.clone(), |d| resolve(ctx.cwd, d));
        if !o.quiet && !o.pipe {
            stdout.extend(header.as_bytes());
        }
        if o.dest.is_some() && !o.pipe {
            ctx.fs.mkdir(&dest, true).await?;
        }
        for n in 0..archive.len() {
            let mut file = archive.by_index(n).map_err(io_error)?;
            let name = file.name().map_err(io_error)?.into_owned();
            if !wanted(&name) {
                continue;
            }
            if file.encrypted() {
                stderr.push_str(&format!(
                    "   skipping: {name}  (encrypted entries aren't supported)\n"
                ));
                exit_code = EXIT_WARNING;
                continue;
            }
            if !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            ) {
                stderr.push_str(&format!(
                    "   skipping: {name}  (compression method {} isn't supported)\n",
                    file.compression()
                ));
                exit_code = EXIT_WARNING;
                continue;
            }
            let Some(target) = safe_target(&dest, &name, o.junk) else {
                stderr.push_str(&format!(
                    "warning:  skipped \"{name}\": the path would leave the destination\n"
                ));
                exit_code = EXIT_WARNING;
                continue;
            };
            if file.is_dir() {
                if !o.junk && !o.pipe {
                    ctx.fs.mkdir(&target, true).await?;
                    if !o.quiet {
                        stdout
                            .extend(format!("   creating: {}\n", rel(&target, ctx.cwd)).as_bytes());
                    }
                }
                continue;
            }
            if file.size() > ENTRY_LIMIT {
                stderr.push_str(&format!(
                    "   skipping: {name}  (larger than the sandbox's {} MiB extraction limit)\n",
                    ENTRY_LIMIT >> 20
                ));
                exit_code = EXIT_WARNING;
                continue;
            }
            let mut data = Vec::new();
            // The declared size can lie: read no more than the limit allows.
            (&mut file)
                .take(ENTRY_LIMIT + 1)
                .read_to_end(&mut data)
                .map_err(io_error)?;
            if data.len() as u64 > ENTRY_LIMIT {
                stderr.push_str(&format!(
                    "   skipping: {name}  (larger than the sandbox's {} MiB extraction limit)\n",
                    ENTRY_LIMIT >> 20
                ));
                exit_code = EXIT_WARNING;
                continue;
            }
            if o.pipe {
                stdout.extend(&data);
                continue;
            }
            if ctx.fs.exists(&target).await.unwrap_or(false) && o.overwrite == Some(false) {
                continue;
            }
            if let Some(parent) = target.parent() {
                ctx.fs.mkdir(parent, true).await?;
            }
            ctx.fs.write_file(&target, &data).await?;
            if !o.quiet {
                let verb = if file.compression() == CompressionMethod::Stored {
                    " extracting"
                } else {
                    "  inflating"
                };
                stdout.extend(format!("{verb}: {}\n", rel(&target, ctx.cwd)).as_bytes());
            }
        }
        Ok(ExecResult {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            ..ExecResult::default()
        })
    }
}

/// A path as unzip prints it: relative to the working directory when under it.
fn rel(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd)
        .map_or_else(|_| path.display().to_string(), |p| p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_targets_stay_inside() {
        assert_eq!(entry_name("./a//b/./c.txt"), "a/b/c.txt");
        let dest = Path::new("/workspace/out");
        assert_eq!(
            safe_target(dest, "dir/a.txt", false),
            Some(PathBuf::from("/workspace/out/dir/a.txt"))
        );
        assert_eq!(
            safe_target(dest, "dir/a.txt", true),
            Some(PathBuf::from("/workspace/out/a.txt"))
        );
        for bad in ["../evil.txt", "a/../../evil.txt", "/etc/passwd", "a\\..\\b"] {
            assert_eq!(safe_target(dest, bad, false), None, "{bad}");
        }
    }

    #[test]
    fn dates_convert() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_454), (2026, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        let t = zip_time(UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600 + 3_723));
        assert_eq!(
            (t.year(), t.month(), t.day(), t.hour(), t.minute()),
            (2026, 1, 1, 1, 2)
        );
        // Before 1980 is the zip format's earliest time.
        assert_eq!(zip_time(UNIX_EPOCH).year(), 1980);
    }
}
