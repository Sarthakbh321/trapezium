//! `read_file` and `write_file`: the sandbox's files, through the file API.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use trapezium_core::sandbox::{FileKind, Sandbox};

use super::{Context, Done, Failure, Tool};
use crate::content::{self, as_text, image_type};
use crate::{Annotations, Content};

/// Text longer than this is cut: more would crowd the model's context.
pub(crate) const TEXT_LIMIT: usize = 128 * 1024;
/// The largest image returned as an image: what model APIs accept.
pub(crate) const IMAGE_LIMIT: usize = 5 * 1024 * 1024;
/// The largest file returned as base64.
pub(crate) const BASE64_LIMIT: usize = 16 * 1024 * 1024;

pub(crate) struct ReadFile;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadEncoding {
    /// Text as text, images as images, a folder as a listing, other files described.
    #[default]
    Auto,
    /// The exact bytes, base64-encoded (for programs, not for reading).
    Base64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadFileArgs {
    /// The file to read: absolute, or relative to the working directory.
    pub path: String,
    /// How to return the contents. Leave it out to read the file.
    #[serde(default)]
    pub encoding: ReadEncoding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadKind {
    Text,
    Image,
    Binary,
    Directory,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ReadFileOutput {
    /// The absolute path in the sandbox.
    pub path: String,
    /// What was found there.
    pub kind: ReadKind,
    /// Size in bytes (0 for a folder).
    pub size: u64,
    /// The MIME type, from the file's extension or contents.
    pub mime_type: String,
    /// Only part of the text was returned.
    pub truncated: bool,
}

impl Tool for ReadFile {
    const NAME: &'static str = "read_file";
    const TITLE: &'static str = "Read a file";
    type Args = ReadFileArgs;
    type Output = ReadFileOutput;

    fn description(ctx: &Context<'_>) -> String {
        format!(
            "Read a file in the sandbox. Text files come back as text (up to {text} KiB; use the \
             shell's head, tail, sed or grep for other parts of longer files). Images (PNG, JPEG, \
             GIF, WebP, up to {image} MiB) come back as images you can see, for example a chart \
             you made. A folder comes back as a list of its entries. Other binary files are \
             described; inspect them with code. Relative paths are relative to {cwd}. This reads \
             the sandbox, not the user's computer.",
            text = TEXT_LIMIT / 1024,
            image = IMAGE_LIMIT / (1024 * 1024),
            cwd = ctx.cwd(),
        )
    }

    fn annotations(_ctx: &Context<'_>) -> Annotations {
        Annotations {
            read_only: true,
            destructive: false,
            idempotent: true,
            open_world: false,
        }
    }

    fn call(
        _ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: ReadFileArgs,
    ) -> Result<Done<ReadFileOutput>, Failure> {
        let path = sandbox.absolute(&args.path);
        if sandbox.fs_stat(&path)?.kind == FileKind::Directory {
            return list(sandbox, path);
        }
        let bytes = sandbox.fs_read(&path)?;
        let size = bytes.len() as u64;
        let link = |mime_type: &str| Content::Link {
            path: path.clone(),
            mime_type: mime_type.to_owned(),
            size,
        };
        let mime = content::mime_type(&path);

        if matches!(args.encoding, ReadEncoding::Base64) {
            if bytes.len() > BASE64_LIMIT {
                return Err(Failure::Message(format!(
                    "{path} is {}; files over {} MiB can't be returned as base64",
                    content::size(size),
                    BASE64_LIMIT / (1024 * 1024)
                )));
            }
            let kind = if image_type(&bytes).is_some() {
                ReadKind::Image
            } else if as_text(&bytes).is_some() {
                ReadKind::Text
            } else {
                ReadKind::Binary
            };
            return Ok(Done {
                content: vec![Content::File {
                    path: path.clone(),
                    mime_type: mime.clone(),
                    data: content::encode(&bytes),
                }],
                output: ReadFileOutput {
                    path,
                    kind,
                    size,
                    mime_type: mime,
                    truncated: false,
                },
            });
        }

        if let Some(image) = image_type(&bytes) {
            if bytes.len() > IMAGE_LIMIT {
                return Err(Failure::Message(format!(
                    "{path} is an image of {}, over the {} MiB that can be shown; make a smaller \
                     copy with code (for example Pillow's thumbnail) and read that",
                    content::size(size),
                    IMAGE_LIMIT / (1024 * 1024)
                )));
            }
            return Ok(Done {
                content: vec![
                    Content::Text {
                        text: format!("{path} ({image}, {})", content::size(size)),
                    },
                    Content::Image {
                        mime_type: image.to_owned(),
                        data: content::encode(&bytes),
                    },
                    link(image),
                ],
                output: ReadFileOutput {
                    path: path.clone(),
                    kind: ReadKind::Image,
                    size,
                    mime_type: image.to_owned(),
                    truncated: false,
                },
            });
        }

        if let Some(text) = as_text(&bytes) {
            let shown = content::truncate(text, TEXT_LIMIT);
            let truncated = shown.len() < text.len();
            let mut body = shown.to_owned();
            if truncated {
                body.push_str(&format!(
                    "\n\n[Showing the first {} of {}. Use the shell (head, tail, sed -n, grep) to \
                     read other parts.]",
                    content::size(shown.len() as u64),
                    content::size(size)
                ));
            }
            if body.is_empty() {
                body = format!("{path} is empty.");
            }
            return Ok(Done {
                content: vec![Content::Text { text: body }, link(&mime)],
                output: ReadFileOutput {
                    path: path.clone(),
                    kind: ReadKind::Text,
                    size,
                    mime_type: mime,
                    truncated,
                },
            });
        }

        Ok(Done {
            content: vec![
                Content::Text {
                    text: format!(
                        "{path} is a binary file ({mime}, {}). It can't be shown as text: inspect \
                         it with run_code or the shell (for example `file`, `unzip -l`, or a Python \
                         library for its format).",
                        content::size(size)
                    ),
                },
                link(&mime),
            ],
            output: ReadFileOutput {
                path: path.clone(),
                kind: ReadKind::Binary,
                size,
                mime_type: mime,
                truncated: false,
            },
        })
    }
}

/// A folder's entries, one per line, folders with a trailing `/`.
fn list(sandbox: &Sandbox, path: String) -> Result<Done<ReadFileOutput>, Failure> {
    let entries = sandbox.fs_list(&path)?;
    let mut text = match entries.len() {
        0 => format!("{path} is an empty folder."),
        1 => format!("{path} is a folder with 1 entry:"),
        n => format!("{path} is a folder with {n} entries:"),
    };
    for entry in &entries {
        match entry.kind {
            FileKind::Directory => text.push_str(&format!("\n{}/", entry.name)),
            FileKind::File => {
                text.push_str(&format!("\n{} ({})", entry.name, content::size(entry.size)))
            }
        }
    }
    Ok(Done {
        content: vec![Content::Text { text }],
        output: ReadFileOutput {
            path,
            kind: ReadKind::Directory,
            size: 0,
            mime_type: "inode/directory".to_owned(),
            truncated: false,
        },
    })
}

pub(crate) struct WriteFile;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WriteEncoding {
    /// `content` is the text of the file, written as UTF-8.
    #[default]
    Text,
    /// `content` is base64: for binary files.
    Base64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteFileArgs {
    /// Where to write: absolute, or relative to the working directory. Missing folders are
    /// created.
    pub path: String,
    /// The whole new contents of the file.
    pub content: String,
    /// How `content` is encoded. Leave it out for text.
    #[serde(default)]
    pub encoding: WriteEncoding,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct WriteFileOutput {
    /// The absolute path in the sandbox.
    pub path: String,
    /// Bytes written.
    pub size: u64,
}

impl Tool for WriteFile {
    const NAME: &'static str = "write_file";
    const TITLE: &'static str = "Write a file";
    type Args = WriteFileArgs;
    type Output = WriteFileOutput;

    fn description(ctx: &Context<'_>) -> String {
        format!(
            "Create or replace a file in the sandbox with the given contents, creating missing \
             folders. Use it for source files, data and configuration: it writes exactly what you \
             give, where shell heredocs and echo can change quotes and special characters. For \
             binary data, pass base64 and set encoding to \"base64\". Relative paths are relative \
             to {cwd}. This writes to the sandbox, not the user's computer.",
            cwd = ctx.cwd(),
        )
    }

    fn annotations(_ctx: &Context<'_>) -> Annotations {
        Annotations {
            read_only: false,
            destructive: true,
            idempotent: true,
            open_world: false,
        }
    }

    fn call(
        _ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: WriteFileArgs,
    ) -> Result<Done<WriteFileOutput>, Failure> {
        let path = sandbox.absolute(&args.path);
        let bytes = match args.encoding {
            WriteEncoding::Text => args.content.into_bytes(),
            WriteEncoding::Base64 => content::decode(&args.content).map_err(Failure::Message)?,
        };
        let size = bytes.len() as u64;
        sandbox.fs_write(&path, bytes)?;
        Ok(Done {
            content: vec![
                Content::Text {
                    text: format!("Wrote {} to {path}.", content::size(size)),
                },
                Content::Link {
                    path: path.clone(),
                    mime_type: content::mime_type(&path),
                    size,
                },
            ],
            output: WriteFileOutput { path, size },
        })
    }
}
