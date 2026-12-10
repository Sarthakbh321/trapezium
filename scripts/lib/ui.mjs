// Terminal output helpers for the repo's Node scripts.
//
// Same rules as xtask and scripts/lib/ui.sh: colour when the stream is a terminal, never with
// NO_COLOR, always with FORCE_COLOR or CLICOLOR_FORCE (CI logs render ANSI).
import { styleText } from "node:util";

const flag = (name) => {
  const v = process.env[name];
  return v !== undefined && v !== "" && v !== "0";
};

function colorFor(stream) {
  if (flag("FORCE_COLOR") || flag("CLICOLOR_FORCE")) return true;
  if ("NO_COLOR" in process.env) return false;
  return Boolean(stream.isTTY);
}

const color = { out: colorFor(process.stdout), err: colorFor(process.stderr) };
const paint = (format, text, on = color.out) =>
  on ? styleText(format, String(text), { validateStream: false }) : String(text);

export const bold = (t) => paint("bold", t);
export const dim = (t) => paint("dim", t);
export const green = (t) => paint("green", t);
export const yellow = (t) => paint("yellow", t);
export const red = (t) => paint("red", t);

export const heading = (title) => console.log(`\n${paint(["bold", "cyan"], `▸ ${title}`)}`);
export const ok = (message) => console.log(`${green("✓")} ${message}`);
export const warn = (message) => console.log(`${yellow("!")} ${message}`);
export const note = (message) => console.log(dim(message));
export const error = (message) =>
  console.error(`${paint(["bold", "red"], "✗ error:", color.err)} ${message}`);

/** Print `message` as an error and exit 1. */
export function die(message) {
  error(message);
  process.exit(1);
}

/**
 * A table with rounded borders. `rows[0]` is the header. A cell is a string, or
 * `{ text, style }` with `style` one of the colour helpers above. Columns in `right` (0-based)
 * are right-aligned.
 */
export function table(rows, { right = [] } = {}) {
  const cells = rows.map((row) =>
    row.map((c) => (typeof c === "object" ? c : { text: String(c), style: (t) => t })),
  );
  const widths = cells[0].map((_, i) => Math.max(...cells.map((r) => (r[i]?.text ?? "").length)));
  const line = (l, f, m, r) => l + widths.map((w) => f.repeat(w + 2)).join(m) + r;
  const out = [line("╭", "─", "┬", "╮")];
  cells.forEach((row, n) => {
    const body = widths.map((w, i) => {
      const { text = "", style } = row[i] ?? {};
      const padded = right.includes(i) ? text.padStart(w) : text.padEnd(w);
      return ` ${n === 0 ? bold(padded) : style(padded)} `;
    });
    out.push(`│${body.join("┆")}│`);
    if (n === 0) out.push(line("╞", "═", "╪", "╡"));
  });
  out.push(line("╰", "─", "┴", "╯"));
  console.log(out.join("\n"));
}
