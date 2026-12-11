//! The workload corpus (`tests/workloads/<category>/<name>/workload.yaml`): the format, a validator,
//! the support summary, and the validated corpus as JSON for the runner
//! (`scripts/run-workloads.py`). The format is documented in `tests/workloads/README.md`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const CATEGORIES: &[&str] = &[
    "data-analysis",
    "coding-agent",
    "shell",
    "file-processing",
    "document-generation",
    "web-and-apis",
    "multi-step-state",
    "expected-unsupported",
];

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub description: String,
    /// Where the pattern comes from (benchmark, framework, user report).
    #[serde(default)]
    pub source: Option<String>,
    pub tags: Vec<String>,
    /// Installed through the API before the steps run (`sb.install`).
    #[serde(default)]
    pub packages: Packages,
    /// Input files placed through the file API, keyed by path relative to `/workspace`.
    #[serde(default)]
    pub files: BTreeMap<String, FileSpec>,
    /// Recorded responses for the network allowlist. Anything else is refused.
    #[serde(default)]
    pub network: Vec<Response>,
    pub steps: Vec<Step>,
    /// Files the workload must leave behind, read back on the host.
    #[serde(default)]
    pub outputs: Vec<Output>,
    pub expect: Expect,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Packages {
    #[serde(default)]
    pub npm: Vec<String>,
    #[serde(default)]
    pub pypi: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum FileSpec {
    Inline(String),
    Fixture { fixture: String },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub url: String,
    #[serde(default = "ok")]
    pub status: u16,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub fixture: Option<String>,
}

const fn ok() -> u16 {
    200
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    #[serde(default)]
    pub sh: Option<String>,
    #[serde(default)]
    pub python: Option<String>,
    #[serde(default)]
    pub js: Option<String>,
    #[serde(default)]
    pub ts: Option<String>,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub restore: Option<String>,
    /// Expected exit code. Default 0, or nonzero when `error` is set.
    #[serde(default)]
    pub exit: Option<i32>,
    #[serde(default)]
    pub stdout: Option<Match>,
    #[serde(default)]
    pub stderr: Option<Match>,
    /// The documented error this step must fail with (for `unsupported`).
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Match {
    #[serde(default)]
    pub equals: Option<String>,
    #[serde(default)]
    pub contains: Vec<String>,
    #[serde(default)]
    pub not_contains: Vec<String>,
    /// stdout parsed as JSON must contain this (subset match, as in conformance).
    #[serde(default)]
    pub json: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub path: String,
    pub kind: Kind,
    /// Text extracted by an independent reader (pages, slides, paragraphs, cells, raw text).
    #[serde(default)]
    pub text: Vec<String>,
    #[serde(default)]
    pub pages: Option<u32>,
    #[serde(default)]
    pub slides: Option<u32>,
    #[serde(default)]
    pub sheets: Vec<String>,
    /// `Sheet!A1` → value, read with cached values.
    #[serde(default)]
    pub cells: BTreeMap<String, serde_json::Value>,
    /// `Sheet!A1` → formula text, e.g. `=SUM(B2:B4)`.
    #[serde(default)]
    pub formulas: BTreeMap<String, String>,
    /// Minimum number of charts (xlsx, pptx).
    #[serde(default)]
    pub charts: Option<u32>,
    /// Minimum number of embedded images (pdf, pptx, docx, xlsx).
    #[serde(default)]
    pub images: Option<u32>,
    #[serde(default)]
    pub columns: Vec<String>,
    /// Data rows, header excluded.
    #[serde(default)]
    pub rows: Option<u64>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// Archive member names.
    #[serde(default)]
    pub entries: Vec<String>,
    #[serde(default)]
    pub json: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Json,
    Csv,
    Html,
    Svg,
    Png,
    Pdf,
    Xlsx,
    Pptx,
    Docx,
    Zip,
    Tar,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Expect {
    /// Runs today, apart from the runner itself. Gating once the runner lands.
    Supported,
    /// Never planned: must fail with the documented error in a step's `error`.
    Unsupported(String),
    /// Planned but missing: the capabilities it waits for.
    Gap(Vec<Gap>),
}

/// Capabilities a workload can wait for. Each maps to a roadmap item; see the README.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Gap {
    Shell,
    ShellInstalls,
    PackageBins,
    ChildProcess,
    ProcessIpc,
    PyodideBuild,
    NodeBuiltins,
    CjsNamedExports,
    Wasi,
    Network,
    Snapshots,
    ShellCommands,
    NpmCli,
    PythonBins,
    Git,
    SqliteCli,
}

impl Gap {
    const ALL: [Self; 16] = [
        Self::Shell,
        Self::ShellInstalls,
        Self::PackageBins,
        Self::ChildProcess,
        Self::ProcessIpc,
        Self::PyodideBuild,
        Self::NodeBuiltins,
        Self::CjsNamedExports,
        Self::Wasi,
        Self::Network,
        Self::Snapshots,
        Self::ShellCommands,
        Self::NpmCli,
        Self::PythonBins,
        Self::Git,
        Self::SqliteCli,
    ];

    const fn id(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::ShellInstalls => "shell-installs",
            Self::PackageBins => "package-bins",
            Self::ChildProcess => "child-process",
            Self::ProcessIpc => "process-ipc",
            Self::PyodideBuild => "pyodide-build",
            Self::NodeBuiltins => "node-builtins",
            Self::CjsNamedExports => "cjs-named-exports",
            Self::Wasi => "wasi",
            Self::Network => "network",
            Self::Snapshots => "snapshots",
            Self::ShellCommands => "shell-commands",
            Self::NpmCli => "npm-cli",
            Self::PythonBins => "python-bins",
            Self::Git => "git",
            Self::SqliteCli => "sqlite-cli",
        }
    }
}

/// A loaded workload and its id (`<category>/<name>`).
#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: String,
    pub category: String,
    #[serde(flatten)]
    pub workload: Workload,
}

/// The validated corpus as JSON, for the runner: one object per workload with its `id`,
/// `category` and every field of `workload.yaml`. Fixture paths stay relative to the workload.
pub fn to_json(entries: &[Entry]) -> Result<String> {
    Ok(serde_json::to_string(entries)?)
}

/// Load and validate every workload under `dir`. All problems are reported together.
pub fn load(dir: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut problems = Vec::new();
    let mut categories: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<Result<_, _>>()?;
    categories.sort_by_key(std::fs::DirEntry::file_name);
    for category in categories {
        if !category.file_type()?.is_dir() {
            continue;
        }
        let category_name = category.file_name().to_string_lossy().into_owned();
        if !CATEGORIES.contains(&category_name.as_str()) {
            problems.push(format!("{category_name}: unknown category"));
            continue;
        }
        let mut names: Vec<_> = std::fs::read_dir(category.path())?.collect::<Result<_, _>>()?;
        names.sort_by_key(std::fs::DirEntry::file_name);
        for name in names {
            let id = format!("{category_name}/{}", name.file_name().to_string_lossy());
            let path = name.path().join("workload.yaml");
            let parsed = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))
                .and_then(|text| {
                    serde_saphyr::from_str::<Workload>(&text).map_err(anyhow::Error::from)
                });
            match parsed {
                Ok(workload) => {
                    problems.extend(
                        check(&name.path(), &category_name, &workload)
                            .into_iter()
                            .map(|p| format!("{id}: {p}")),
                    );
                    entries.push(Entry {
                        id,
                        category: category_name.clone(),
                        workload,
                    });
                }
                Err(err) => problems.push(format!("{id}: {err:#}")),
            }
        }
    }
    if !problems.is_empty() {
        bail!("invalid workloads:\n  {}", problems.join("\n  "));
    }
    Ok(entries)
}

fn is_kebab(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn check(dir: &Path, category: &str, w: &Workload) -> Vec<String> {
    let mut p = Vec::new();
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
    if !name.as_deref().is_some_and(is_kebab) {
        p.push("directory name must be kebab-case".into());
    }
    if w.description.trim().is_empty() {
        p.push("empty description".into());
    }
    if w.tags.is_empty() {
        p.push("no tags".into());
    }
    for tag in &w.tags {
        if !is_kebab(tag) {
            p.push(format!("tag `{tag}` must be kebab-case"));
        }
    }
    for (path, spec) in &w.files {
        if path.starts_with('/') || path.split('/').any(|c| c == ".." || c.is_empty()) {
            p.push(format!("file `{path}` must be relative to /workspace"));
        }
        if let FileSpec::Fixture { fixture } = spec {
            check_fixture(dir, fixture, &mut p);
        }
    }
    for r in &w.network {
        if !r.url.starts_with("https://") {
            p.push(format!("network `{}` must be https", r.url));
        }
        match (&r.body, &r.fixture) {
            (Some(_), None) => {}
            (None, Some(fixture)) => check_fixture(dir, fixture, &mut p),
            _ => p.push(format!(
                "network `{}` needs exactly one of body, fixture",
                r.url
            )),
        }
    }
    if w.steps.is_empty() {
        p.push("no steps".into());
    }
    let mut snapshots = Vec::new();
    for (i, s) in w.steps.iter().enumerate() {
        let n = i + 1;
        let actions = [&s.sh, &s.python, &s.js, &s.ts, &s.snapshot, &s.restore];
        if actions.iter().filter(|a| a.is_some()).count() != 1 {
            p.push(format!(
                "step {n}: needs exactly one of sh, python, js, ts, snapshot, restore"
            ));
        }
        if let Some(name) = &s.snapshot {
            snapshots.push(name);
        }
        if let Some(name) = &s.restore
            && !snapshots.contains(&name)
        {
            p.push(format!("step {n}: restores unknown snapshot `{name}`"));
        }
        if s.error.is_some() && s.exit == Some(0) {
            p.push(format!("step {n}: an error step cannot expect exit 0"));
        }
        if let Some(error) = &s.error
            && !error
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            p.push(format!("step {n}: error `{error}` must be snake_case"));
        }
    }
    for o in &w.outputs {
        check_output(o, &mut p);
    }
    match &w.expect {
        Expect::Supported => {}
        Expect::Unsupported(reason) => {
            if reason.trim().is_empty() {
                p.push("unsupported needs a reason".into());
            }
            if !w.steps.iter().any(|s| s.error.is_some()) {
                p.push("unsupported needs a step with the documented `error`".into());
            }
        }
        Expect::Gap(gaps) => {
            if gaps.is_empty() {
                p.push("gap needs at least one capability".into());
            }
            let mut sorted = gaps.clone();
            sorted.sort();
            sorted.dedup();
            if sorted.len() != gaps.len() {
                p.push("gap lists a capability twice".into());
            }
        }
    }
    if category == "expected-unsupported" && !matches!(w.expect, Expect::Unsupported(_)) {
        p.push("everything in expected-unsupported must expect unsupported".into());
    }
    p
}

fn check_fixture(dir: &Path, fixture: &str, p: &mut Vec<String>) {
    if fixture.starts_with('/') || fixture.split('/').any(|c| c == "..") {
        p.push(format!("fixture `{fixture}` must stay inside the workload"));
    } else if !dir.join(fixture).is_file() {
        p.push(format!("fixture `{fixture}` does not exist"));
    }
}

fn check_output(o: &Output, p: &mut Vec<String>) {
    use Kind::{Csv, Docx, Html, Json, Pdf, Png, Pptx, Svg, Tar, Text, Xlsx, Zip};
    let fields: [(&str, bool, &[Kind]); 13] = [
        (
            "text",
            !o.text.is_empty(),
            &[Text, Json, Csv, Html, Svg, Pdf, Xlsx, Pptx, Docx],
        ),
        ("pages", o.pages.is_some(), &[Pdf]),
        ("slides", o.slides.is_some(), &[Pptx]),
        ("sheets", !o.sheets.is_empty(), &[Xlsx]),
        ("cells", !o.cells.is_empty(), &[Xlsx]),
        ("formulas", !o.formulas.is_empty(), &[Xlsx]),
        ("charts", o.charts.is_some(), &[Xlsx, Pptx]),
        ("images", o.images.is_some(), &[Pdf, Pptx, Docx, Xlsx]),
        ("columns", !o.columns.is_empty(), &[Csv]),
        ("rows", o.rows.is_some(), &[Csv]),
        ("width", o.width.is_some(), &[Png]),
        ("height", o.height.is_some(), &[Png]),
        ("entries", !o.entries.is_empty(), &[Zip, Tar]),
    ];
    for (field, set, kinds) in fields {
        if set && !kinds.contains(&o.kind) {
            p.push(format!(
                "output `{}`: `{field}` does not apply to {:?}",
                o.path, o.kind
            ));
        }
    }
    if o.json.is_some() && o.kind != Json {
        p.push(format!("output `{}`: `json` needs kind json", o.path));
    }
    if o.path.starts_with('/') || o.path.split('/').any(|c| c == "..") {
        p.push(format!(
            "output `{}` must be relative to /workspace",
            o.path
        ));
    }
}

/// Print the support summary for a terminal: per category, then what the gaps wait for.
pub fn print_summary(entries: &[Entry]) {
    use comfy_table::Color;

    use crate::ui;

    let status = |e: &Entry| match e.workload.expect {
        Expect::Supported => 0,
        Expect::Gap(_) => 1,
        Expect::Unsupported(_) => 2,
    };
    ui::heading(&format!("Workload corpus · {} workloads", entries.len()));
    let mut table = ui::table(
        &[
            "Category",
            "Workloads",
            "Supported",
            "Gap",
            "Unsupported",
            "Supported of planned",
        ],
        &[1, 2, 3, 4],
    );
    let mut totals = [0usize; 3];
    for category in CATEGORIES {
        let mut row = [0usize; 3];
        for e in entries.iter().filter(|e| e.category == *category) {
            row[status(e)] += 1;
        }
        let n: usize = row.iter().sum();
        for (t, r) in totals.iter_mut().zip(row) {
            *t += r;
        }
        let planned = n - row[2];
        table.add_row(vec![
            comfy_table::Cell::new(category),
            comfy_table::Cell::new(n),
            ui::count(row[0], Color::Green),
            ui::count(row[1], Color::Yellow),
            ui::count(row[2], Color::DarkGrey),
            if planned == 0 {
                ui::cell("n/a", comfy_table::Color::DarkGrey)
            } else {
                comfy_table::Cell::new(ui::bar(row[0], planned, 20, ui::green))
            },
        ]);
    }
    let all: usize = totals.iter().sum();
    table.add_row(vec![
        ui::cell("Total", Color::Reset).add_attribute(comfy_table::Attribute::Bold),
        comfy_table::Cell::new(all).add_attribute(comfy_table::Attribute::Bold),
        ui::count(totals[0], Color::Green).add_attribute(comfy_table::Attribute::Bold),
        ui::count(totals[1], Color::Yellow).add_attribute(comfy_table::Attribute::Bold),
        ui::count(totals[2], Color::DarkGrey).add_attribute(comfy_table::Attribute::Bold),
        comfy_table::Cell::new(ui::bar(totals[0], all - totals[2], 20, ui::green)),
    ]);
    println!("{table}");
    let planned = all - totals[2];
    println!(
        "{} of {planned} planned workloads supported ({}%); expected-unsupported ones aren't planned.",
        ui::bold(&ui::green(&totals[0].to_string())),
        (totals[0] * 100).checked_div(planned).unwrap_or(0),
    );

    ui::heading("What the gaps wait for");
    let mut waiting: Vec<(Gap, usize)> = Gap::ALL
        .iter()
        .map(|&gap| {
            let n = entries
                .iter()
                .filter(|e| matches!(&e.workload.expect, Expect::Gap(g) if g.contains(&gap)))
                .count();
            (gap, n)
        })
        .collect();
    waiting.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let most = waiting.first().map_or(0, |w| w.1);
    let mut table = ui::table(&["Capability", "Workloads", ""], &[1]);
    for (gap, n) in waiting {
        table.add_row(vec![
            ui::cell(gap.id(), Color::Yellow),
            ui::count(n, Color::Yellow),
            comfy_table::Cell::new(ui::bar(n, most, 20, ui::yellow)),
        ]);
    }
    println!("{table}");
    println!(
        "{}",
        ui::dim("A workload can wait on several capabilities. Gap list: tests/workloads/README.md")
    );
}

/// The support summary as Markdown: per category, then per gap.
pub fn summary(entries: &[Entry]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "| Category | Workloads | Supported | Gap | Unsupported |\n|---|---|---|---|---|"
    );
    let mut totals = [0usize; 4];
    for category in CATEGORIES {
        let mut row = [0usize; 4];
        for e in entries.iter().filter(|e| e.category == *category) {
            row[0] += 1;
            row[match e.workload.expect {
                Expect::Supported => 1,
                Expect::Gap(_) => 2,
                Expect::Unsupported(_) => 3,
            }] += 1;
        }
        for (t, r) in totals.iter_mut().zip(row) {
            *t += r;
        }
        let _ = writeln!(
            out,
            "| {category} | {} | {} | {} | {} |",
            row[0], row[1], row[2], row[3]
        );
    }
    let _ = writeln!(
        out,
        "| **Total** | {} | {} | {} | {} |\n\n| Gap | Workloads waiting |\n|---|---|",
        totals[0], totals[1], totals[2], totals[3]
    );
    for gap in Gap::ALL {
        let waiting = entries
            .iter()
            .filter(|e| matches!(&e.workload.expect, Expect::Gap(g) if g.contains(&gap)))
            .count();
        let _ = writeln!(out, "| {} | {waiting} |", gap.id());
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn parse(yaml: &str) -> Workload {
        serde_saphyr::from_str(yaml).unwrap()
    }

    #[test]
    fn the_corpus_is_valid() {
        let entries = load(&crate::repo_root().join("tests/workloads")).unwrap();
        assert!(entries.len() >= 40, "only {} workloads", entries.len());
        for category in CATEGORIES {
            assert!(
                entries.iter().any(|e| e.category == *category),
                "no workloads in {category}"
            );
        }
    }

    #[test]
    fn expectations_parse() {
        let base = "description: d\ntags: [t]\nsteps: [{sh: 'true'}]\n";
        assert!(matches!(
            parse(&format!("{base}expect: supported")).expect,
            Expect::Supported
        ));
        assert!(matches!(
            parse(&format!("{base}expect: {{gap: [shell, network]}}")).expect,
            Expect::Gap(g) if g == [Gap::Shell, Gap::Network]
        ));
        assert!(
            serde_saphyr::from_str::<Workload>(&format!("{base}expect: {{gap: [teleport]}}"))
                .is_err()
        );
        assert!(
            serde_saphyr::from_str::<Workload>(&format!("{base}expect: supported\nextra: 1"))
                .is_err()
        );
    }

    #[test]
    fn checks_catch_mistakes() {
        let dir = Path::new("/nonexistent/bad_Name");
        let w = parse(
            "description: d\ntags: [Bad]\nfiles: {/abs: x, f: {fixture: nope}}\n\
             steps: [{sh: a, python: b}, {restore: s}, {sh: c, error: Bad, exit: 0}]\n\
             outputs: [{path: o, kind: png, pages: 1}, {path: j, kind: text, json: 1}]\n\
             expect: supported",
        );
        let problems = check(dir, "shell", &w).join("\n");
        for needle in [
            "kebab-case",
            "tag `Bad`",
            "relative to /workspace",
            "does not exist",
            "exactly one of",
            "unknown snapshot",
            "cannot expect exit 0",
            "snake_case",
            "`pages` does not apply",
            "needs kind json",
        ] {
            assert!(
                problems.contains(needle),
                "missing `{needle}` in:\n{problems}"
            );
        }
        let w = parse("description: d\ntags: [t]\nsteps: [{sh: x}]\nexpect: {unsupported: ''}");
        let problems = check(dir, "expected-unsupported", &w).join("\n");
        assert!(problems.contains("needs a reason"));
        assert!(problems.contains("documented `error`"));
        let w = parse("description: d\ntags: [t]\nsteps: [{sh: x}]\nexpect: {gap: [shell, shell]}");
        assert!(check(dir, "shell", &w).join("\n").contains("twice"));
        assert!(
            check(dir, "expected-unsupported", &w)
                .join("\n")
                .contains("must expect unsupported")
        );
    }
}
