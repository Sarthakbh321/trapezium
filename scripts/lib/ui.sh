# shellcheck shell=bash
# Terminal output helpers for the repo's shell scripts. Source it: `. "$(dirname "$0")/lib/ui.sh"`.
#
# Same rules as xtask and scripts/lib/ui.mjs: colour when the stream is a terminal, never with
# NO_COLOR, always with FORCE_COLOR or CLICOLOR_FORCE (CI logs render ANSI).

_ui_color() { # fd
  case "${FORCE_COLOR:-}${CLICOLOR_FORCE:-}" in "" | 0 | 00) ;; *) return 0 ;; esac
  [ -z "${NO_COLOR+set}" ] && [ -t "$1" ]
}
if _ui_color 1; then
  UI_BOLD=$'\e[1m' UI_DIM=$'\e[2m' UI_RED=$'\e[31m' UI_GREEN=$'\e[32m' UI_YELLOW=$'\e[33m'
  UI_CYAN=$'\e[36m' UI_RESET=$'\e[0m'
else
  UI_BOLD="" UI_DIM="" UI_RED="" UI_GREEN="" UI_YELLOW="" UI_CYAN="" UI_RESET=""
fi
if _ui_color 2; then _UI_ERR=$'\e[1;31m' _UI_ERR_RESET=$'\e[0m'; else _UI_ERR="" _UI_ERR_RESET=""; fi

ui_heading() { printf '\n%s▸ %s%s\n' "$UI_BOLD$UI_CYAN" "$*" "$UI_RESET"; }
ui_ok() { printf '%s✓%s %s\n' "$UI_GREEN" "$UI_RESET" "$*"; }
ui_warn() { printf '%s!%s %s\n' "$UI_YELLOW" "$UI_RESET" "$*"; }
ui_note() { printf '%s%s%s\n' "$UI_DIM" "$*" "$UI_RESET"; }
ui_error() { printf '%s✗ error:%s %s\n' "$_UI_ERR" "$_UI_ERR_RESET" "$*" >&2; }
ui_die() { ui_error "$@"; exit 1; }

# A table with rounded borders. Rows are `|`-separated cells; the first row is the header.
# A cell may start with a style tag: `ok:`, `warn:`, `err:`, `bold:` or `dim:`.
# Columns listed in UI_RIGHT (e.g. `UI_RIGHT="2 3"`, 1-based) are right-aligned.
#   ui_table "Piece|Size" "Worker|19.5 MB" "bold:Total|bold:25.8 MB"
ui_table() {
  printf '%s\n' "$@" | awk -F'|' -v right=" ${UI_RIGHT:-} " \
    -v B="$UI_BOLD" -v D="$UI_DIM" -v R="$UI_RED" -v G="$UI_GREEN" -v Y="$UI_YELLOW" -v Z="$UI_RESET" '
    function style(cell) {
      if (cell ~ /^ok:/) return G; if (cell ~ /^warn:/) return Y; if (cell ~ /^err:/) return R
      if (cell ~ /^bold:/) return B; if (cell ~ /^dim:/) return D; return ""
    }
    function strip(cell) { sub(/^(ok|warn|err|bold|dim):/, "", cell); return cell }
    function line(l, f, m, r,   i, s) {
      s = l; for (i = 1; i <= cols; i++) { s = s rep(f, w[i] + 2) (i < cols ? m : r) }; print s
    }
    function rep(ch, n,   s) { s = ""; while (n-- > 0) s = s ch; return s }
    { rows++; for (i = 1; i <= NF; i++) { cell[rows, i] = $i; t = strip($i); if (length(t) > w[i]) w[i] = length(t) }
      if (NF > cols) cols = NF }
    END {
      line("╭", "─", "┬", "╮")
      for (r = 1; r <= rows; r++) {
        s = "│"
        for (i = 1; i <= cols; i++) {
          raw = cell[r, i]; t = strip(raw); st = (r == 1) ? B : style(raw)
          pad = rep(" ", w[i] - length(t))
          body = (index(right, " " i " ") ? pad t : t pad)
          s = s " " st body (st != "" ? Z : "") " " (i < cols ? "┆" : "│")
        }
        print s
        if (r == 1) line("╞", "═", "╪", "╡")
      }
      line("╰", "─", "┴", "╯")
    }'
}
