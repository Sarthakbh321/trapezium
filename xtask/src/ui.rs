//! Terminal output for the repo tasks: colour, status marks and tables.
//!
//! Colour is on when stdout is a terminal, off when `NO_COLOR` is set, and forced on by
//! `FORCE_COLOR` or `CLICOLOR_FORCE` (CI logs render ANSI). Without colour the same text and
//! tables are printed plainly, so output stays readable in logs and files. The shell and Node
//! scripts follow the same rules (`scripts/lib/ui.sh`, `scripts/lib/ui.mjs`).

use std::io::IsTerminal;
use std::sync::OnceLock;

use comfy_table::presets::UTF8_FULL_CONDENSED;
use comfy_table::{Attribute, Cell, CellAlignment, Color, Table};

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Whether to colour stdout.
pub fn color() -> bool {
    static COLOR: OnceLock<bool> = OnceLock::new();
    *COLOR.get_or_init(|| {
        if flag("FORCE_COLOR") || flag("CLICOLOR_FORCE") {
            true
        } else if std::env::var_os("NO_COLOR").is_some() {
            false
        } else {
            std::io::stdout().is_terminal()
        }
    })
}

fn paint(code: &str, text: &str) -> String {
    if color() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

pub fn bold(text: &str) -> String {
    paint("1", text)
}
pub fn dim(text: &str) -> String {
    paint("2", text)
}
pub fn green(text: &str) -> String {
    paint("32", text)
}
pub fn yellow(text: &str) -> String {
    paint("33", text)
}
pub fn red(text: &str) -> String {
    paint("31", text)
}

/// A section heading.
pub fn heading(title: &str) {
    println!("\n{}", paint("1;36", &format!("▸ {title}")));
}

pub fn ok(message: &str) {
    println!("{} {message}", green("✓"));
}

/// An error line on stderr (coloured by the same rule as stdout).
pub fn error(message: &str) {
    eprintln!("{} {message}", red(&bold("✗ error:")));
}

/// A table with rounded borders and a bold header. The columns in `numeric` are right-aligned.
pub fn table(header: &[&str], numeric: &[usize]) -> Table {
    let mut table = Table::new();
    table.load_style(UTF8_FULL_CONDENSED.with_rounded_corners());
    // The table must not decide about colour itself: it would drop it in CI even when forced.
    table.force_no_tty();
    if color() {
        table.enforce_styling();
    }
    table.set_header(
        header
            .iter()
            .map(|h| Cell::new(h).add_attribute(Attribute::Bold)),
    );
    for (i, column) in table.column_iter_mut().enumerate() {
        if numeric.contains(&i) {
            column.set_cell_alignment(CellAlignment::Right);
        }
    }
    table
}

/// A cell in `color` (plain when colour is off: the table handles that).
pub fn cell(text: impl ToString, color: Color) -> Cell {
    Cell::new(text.to_string()).fg(color)
}

/// A count cell: coloured when non-zero, dimmed when zero.
pub fn count(n: usize, color: Color) -> Cell {
    if n == 0 {
        Cell::new("·").fg(Color::DarkGrey)
    } else {
        Cell::new(n).fg(color)
    }
}

/// A bar of `width` cells, filled in proportion to `part / whole` and drawn with `fill`
/// ([`green`], [`yellow`], ...).
pub fn bar(part: usize, whole: usize, width: usize, fill: fn(&str) -> String) -> String {
    let filled = (part * width + whole / 2)
        .checked_div(whole)
        .unwrap_or(0)
        .min(width);
    format!(
        "{}{}",
        fill(&"█".repeat(filled)),
        dim(&"░".repeat(width - filled))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_round_and_fill() {
        // Strip ANSI so the test holds with or without colour.
        let plain = |s: String| s.replace('\x1b', "");
        let count = |s: &str, ch: char| s.chars().filter(|&c| c == ch).count();
        let b = plain(bar(19, 64, 20, green));
        assert_eq!((count(&b, '█'), count(&b, '░')), (6, 14));
        let b = plain(bar(0, 0, 4, yellow));
        assert_eq!(count(&b, '░'), 4);
    }
}
