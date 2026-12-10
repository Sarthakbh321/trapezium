"""Terminal output helpers for the repo's Python scripts.

Same rules as xtask, scripts/lib/ui.sh and scripts/lib/ui.mjs: colour when the stream is a
terminal, never with NO_COLOR, always with FORCE_COLOR or CLICOLOR_FORCE (CI logs render ANSI).
"""

from __future__ import annotations

import os
import sys
from collections.abc import Callable, Sequence
from typing import NoReturn, TextIO

Style = Callable[[str], str]


def _flag(name: str) -> bool:
    return os.environ.get(name, "") not in ("", "0")


def _color(stream: TextIO) -> bool:
    if _flag("FORCE_COLOR") or _flag("CLICOLOR_FORCE"):
        return True
    if "NO_COLOR" in os.environ:
        return False
    return stream.isatty()


_COLOR = {"out": _color(sys.stdout), "err": _color(sys.stderr)}
_CODES = {"bold": "1", "dim": "2", "red": "31", "green": "32", "yellow": "33", "cyan": "36"}


def _paint(styles: Sequence[str], text: object, stream: str = "out") -> str:
    if not _COLOR[stream]:
        return str(text)
    codes = ";".join(_CODES[s] for s in styles)
    return f"\033[{codes}m{text}\033[0m"


def bold(text: object) -> str:
    return _paint(["bold"], text)


def dim(text: object) -> str:
    return _paint(["dim"], text)


def green(text: object) -> str:
    return _paint(["green"], text)


def yellow(text: object) -> str:
    return _paint(["yellow"], text)


def red(text: object) -> str:
    return _paint(["red"], text)


def plain(text: object) -> str:
    return str(text)


def heading(title: str) -> None:
    print(f"\n{_paint(['bold', 'cyan'], f'▸ {title}')}", flush=True)


def ok(message: str) -> None:
    print(f"{green('✓')} {message}", flush=True)


def warn(message: str) -> None:
    print(f"{yellow('!')} {message}", flush=True)


def note(message: str) -> None:
    print(dim(message), flush=True)


def error(message: str) -> None:
    print(f"{_paint(['bold', 'red'], '✗ error:', 'err')} {message}", file=sys.stderr, flush=True)


def die(message: str) -> NoReturn:
    """Print ``message`` as an error and exit 1."""
    error(message)
    sys.exit(1)


Cell = str | tuple[str, Style]


def table(rows: Sequence[Sequence[Cell]], right: Sequence[int] = ()) -> None:
    """A table with rounded borders. ``rows[0]`` is the header. A cell is a string, or
    ``(text, style)`` with ``style`` one of the colour helpers above. Columns in ``right``
    (0-based) are right-aligned."""
    cells = [[c if isinstance(c, tuple) else (c, plain) for c in row] for row in rows]
    widths = [max(len(row[i][0]) for row in cells if i < len(row)) for i in range(len(cells[0]))]

    def line(left: str, fill: str, mid: str, end: str) -> str:
        return left + mid.join(fill * (w + 2) for w in widths) + end

    out = [line("╭", "─", "┬", "╮")]
    for n, row in enumerate(cells):
        body: list[str] = []
        for i, width in enumerate(widths):
            text, style = row[i] if i < len(row) else ("", plain)
            padded = text.rjust(width) if i in right else text.ljust(width)
            body.append(f" {bold(padded) if n == 0 else style(padded)} ")
        out.append("│" + "┆".join(body) + "│")
        if n == 0:
            out.append(line("╞", "═", "╪", "╡"))
    out.append(line("╰", "─", "┴", "╯"))
    print("\n".join(out), flush=True)
