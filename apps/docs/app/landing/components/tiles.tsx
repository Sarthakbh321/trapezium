import { useId } from "react";

/** One tile: its long side, its short side, and the height of a row. */
const LONG = 104;
const SHORT = 60;
const ROW = 58;
const STEP = (LONG + SHORT) / 2;
const GAP = 3;

/** The size of the repeat. Both are even, so the alternation carries on across its edges. */
const COLUMNS = 18;
const ROWS = 10;

/** The coloured tiles, as [row, column, strength]. Not column 0: the pattern cuts it in half. */
const FILLED = [
  [0, 3, 0.9],
  [0, 12, 0.4],
  [1, 7, 0.5],
  [1, 16, 0.8],
  [2, 1, 0.4],
  [3, 10, 0.9],
  [3, 5, 0.35],
  [4, 14, 0.5],
  [5, 2, 0.8],
  [5, 8, 0.4],
  [6, 17, 0.4],
  [6, 11, 0.6],
  [7, 4, 0.5],
  [8, 15, 0.9],
  [8, 7, 0.7],
  [9, 1, 0.5],
  [9, 12, 0.35],
] as const;

/** Tiles face up and down by turns, along a row and from one row to the next. */
function tile(row: number, column: number) {
  const [top, bottom] = (row + column) % 2 ? [LONG, SHORT] : [SHORT, LONG];
  const [x, y] = [column * STEP, row * ROW];
  return `M${x - top / 2 + GAP} ${y + GAP}H${x + top / 2 - GAP}L${x + bottom / 2 - GAP} ${y + ROW - GAP}H${x - bottom / 2 + GAP}Z`;
}

const OUTLINES = Array.from({ length: ROWS }, (_, row) =>
  // One extra column: the first tile is cut by the pattern's left edge and finished at its right.
  Array.from({ length: COLUMNS + 1 }, (_, column) => tile(row, column)).join(""),
).join("");

/**
 * Interlocking trapeziums behind a section. Colours are the section's `--tile` and `--tile-line`.
 */
export function Tiles() {
  const id = useId();
  return (
    <svg className="tiles" aria-hidden="true">
      <pattern id={id} width={COLUMNS * STEP} height={ROWS * ROW} patternUnits="userSpaceOnUse">
        {FILLED.map(([row, column, strength]) => (
          <path
            key={`${row}:${column}`}
            className="tile"
            d={tile(row, column)}
            opacity={strength}
          />
        ))}
        <path className="tile-lines" d={OUTLINES} />
      </pattern>
      <rect width="100%" height="100%" fill={`url(#${id})`} />
    </svg>
  );
}
