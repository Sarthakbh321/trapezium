//! `import_file` and `save_file`: single files between the host's allowed folders and the sandbox.
//! Each exists only when the host configured its folders ([`crate::HostAccess`]).

use std::io::Read;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use trapezium_core::sandbox::{FileKind, Sandbox};

use super::{Context, Done, Failure, Tool};
use crate::content;
use crate::host::{open_regular, write_atomically};
use crate::{Annotations, Content};

pub(crate) struct ImportFile;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportFileArgs {
    /// The file on the user's computer. Absolute, starting with `~`, or relative to the first
    /// allowed folder.
    pub from: String,
    /// Where to put it in the sandbox. Leave it out to use the file's name in the working
    /// directory.
    #[serde(default)]
    pub to: Option<String>,
    /// Replace a file already at `to`.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ImportFileOutput {
    /// The file that was read on the host, with symlinks resolved.
    pub from: String,
    /// The absolute path in the sandbox.
    pub to: String,
    /// Bytes copied.
    pub size: u64,
}

impl Tool for ImportFile {
    const NAME: &'static str = "import_file";
    const TITLE: &'static str = "Import a file from the user's computer";
    type Args = ImportFileArgs;
    type Output = ImportFileOutput;

    fn available(ctx: &Context<'_>) -> bool {
        !ctx.host.read_folders().is_empty()
    }

    fn description(ctx: &Context<'_>) -> String {
        format!(
            "Copy a file from the user's computer into the sandbox, so code in the sandbox can use \
             it. Use it when the user names or attaches a file that is on their computer. Only files \
             in these folders (and their subfolders) can be imported: {folders}. One file per call; \
             the copy is separate, so changes in the sandbox don't touch the original.",
            folders = folders(ctx.host.read_folders()),
        )
    }

    fn annotations(_ctx: &Context<'_>) -> Annotations {
        Annotations {
            read_only: false,
            destructive: false,
            idempotent: true,
            open_world: true,
        }
    }

    fn call(
        ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: ImportFileArgs,
    ) -> Result<Done<ImportFileOutput>, Failure> {
        let host_path = ctx.host.readable(&args.from).map_err(Failure::Message)?;
        let (file, len) = open_regular(&host_path).map_err(Failure::Message)?;
        let to = match &args.to {
            Some(to) => sandbox.absolute(to),
            None => {
                let name = host_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                sandbox.absolute(&name)
            }
        };
        let mut free = sandbox.fs_free_bytes()?;
        if sandbox.fs_exists(&to)? {
            let existing = sandbox.fs_stat(&to)?;
            if existing.kind == FileKind::Directory {
                return Err(Failure::Message(format!(
                    "{to} is a folder in the sandbox; give the path of the file to create, such as \
                     {to}/{}",
                    host_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )));
            }
            if !args.overwrite {
                return Err(Failure::Message(format!(
                    "{to} already exists in the sandbox; set overwrite to replace it"
                )));
            }
            free = free.saturating_add(existing.size);
        }
        if len > free {
            return Err(Failure::Message(format!(
                "{} is {}, but the sandbox has {} free (fs.max_bytes)",
                host_path.display(),
                content::size(len),
                content::size(free)
            )));
        }
        // Read no more than was checked: a file that grew since is refused, not copied in part.
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(len.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| Failure::Message(format!("couldn't read {}: {e}", host_path.display())))?;
        if bytes.len() as u64 != len {
            return Err(Failure::Message(format!(
                "{} changed while it was being read; try again",
                host_path.display()
            )));
        }
        sandbox.fs_write(&to, bytes)?;
        let from = host_path.display().to_string();
        Ok(Done {
            content: vec![
                Content::Text {
                    text: format!("Imported {from} ({}) to {to}.", content::size(len)),
                },
                Content::Link {
                    path: to.clone(),
                    mime_type: content::mime_type(&to),
                    size: len,
                },
            ],
            output: ImportFileOutput {
                from,
                to,
                size: len,
            },
        })
    }
}

pub(crate) struct SaveFile;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveFileArgs {
    /// The file in the sandbox: absolute, or relative to the working directory.
    pub path: String,
    /// Where to save it, relative to the output folder (subfolders are created). Leave it out to
    /// use the file's name.
    #[serde(default)]
    pub name: Option<String>,
    /// Replace a file already there.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SaveFileOutput {
    /// The absolute path in the sandbox.
    pub from: String,
    /// Where it was saved on the user's computer.
    pub to: String,
    /// Bytes copied.
    pub size: u64,
}

impl Tool for SaveFile {
    const NAME: &'static str = "save_file";
    const TITLE: &'static str = "Save a file to the user's computer";
    type Args = SaveFileArgs;
    type Output = SaveFileOutput;

    fn available(ctx: &Context<'_>) -> bool {
        ctx.host.output_folder().is_some()
    }

    fn description(ctx: &Context<'_>) -> String {
        format!(
            "Copy a file from the sandbox to the user's computer, into {folder}. Use it to hand \
             over results the user asked for, such as a report, a chart or a cleaned data file. \
             Files can only be saved inside that folder. One file per call; an existing file is \
             replaced only with overwrite.",
            folder = ctx
                .host
                .output_folder()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        )
    }

    fn annotations(_ctx: &Context<'_>) -> Annotations {
        Annotations {
            read_only: false,
            destructive: true,
            idempotent: true,
            open_world: true,
        }
    }

    fn call(
        ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: SaveFileArgs,
    ) -> Result<Done<SaveFileOutput>, Failure> {
        let from = sandbox.absolute(&args.path);
        let bytes = sandbox.fs_read(&from)?;
        let name = args.name.unwrap_or_else(|| {
            from.rsplit('/')
                .next()
                .map(str::to_owned)
                .unwrap_or_default()
        });
        let dest = ctx
            .host
            .writable(&name, args.overwrite)
            .map_err(Failure::Message)?;
        write_atomically(&dest, &bytes, args.overwrite).map_err(Failure::Message)?;
        let size = bytes.len() as u64;
        let to = dest.display().to_string();
        Ok(Done {
            content: vec![Content::Text {
                text: format!("Saved {from} ({}) to {to}.", content::size(size)),
            }],
            output: SaveFileOutput { from, to, size },
        })
    }
}

fn folders(paths: &[std::path::PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}
