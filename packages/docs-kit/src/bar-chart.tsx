/**
 * A horizontal bar chart for docs pages, rendered on the server as plain HTML.
 *
 * - One series, so one colour and no legend. The value sits at each bar's end; hovering a row
 *   (or focusing it) highlights it and shows the row's full text as a tooltip.
 * - `scale="log"` for times that span several powers of ten (0.1 ms to seconds): each gridline
 *   is ten times the one before. Times always use 0.01 ms to 10 s, so bars on different charts of
 *   a page compare. `scale="linear"` for amounts such as memory.
 * - `reference` draws a dashed line with its name and value, such as a default limit.
 * - Put the same numbers in a table next to the chart, for screen readers and `llms.txt`.
 */

import type { ReactNode } from "react";

type Unit = "ms" | "MiB";

export interface BarChartRow {
  label: string;
  value: number;
  /** Shown in the tooltip after the label, such as what was measured. */
  note?: string;
}

export interface BarChartProps {
  title: string;
  /** A line under the title: what was measured and how to read it. */
  description?: string;
  rows: BarChartRow[];
  unit: Unit;
  scale?: "log" | "linear";
  reference?: { label: string; value: number };
}

export function BarChart({
  title,
  description,
  rows,
  unit,
  scale = "log",
  reference,
}: BarChartProps) {
  const axis = scale === "log" ? logAxis(rows, unit) : linearAxis(rows, reference?.value);
  const at = (v: number) => `${(axis.position(v) * 100).toFixed(3)}%`;
  return (
    <figure className="not-prose my-8">
      <figcaption className="mb-3">
        <span className="block font-medium text-fd-foreground">{title}</span>
        {description && (
          <span className="block text-sm text-fd-muted-foreground">{description}</span>
        )}
      </figcaption>
      <ul className="m-0 list-none p-0">
        {rows.map((row) => {
          const text = `${row.label}: ${format(row.value, unit)}${row.note ? ` (${row.note})` : ""}`;
          return (
            <li
              key={row.label}
              title={text}
              aria-label={text}
              // biome-ignore lint/a11y/noNoninteractiveTabindex: rows are focusable so keyboard users get the highlight and the full text.
              tabIndex={0}
              className="grid grid-cols-1 gap-x-4 rounded-md px-2 outline-none hover:bg-fd-accent focus-visible:bg-fd-accent focus-visible:ring-2 focus-visible:ring-fd-ring sm:grid-cols-[minmax(0,15rem)_1fr]"
            >
              <span className="self-center pt-1 text-sm text-fd-foreground sm:py-1.5">
                {row.label}
              </span>
              <Track>
                {axis.ticks.map((t) => (
                  <Gridline key={t} left={at(t)} />
                ))}
                {reference && <ReferenceLine left={at(reference.value)} />}
                <span
                  className="absolute top-1/2 left-0 h-4 -translate-y-1/2 rounded-r-[4px] bg-[#6231d8] dark:bg-[#9f7cf6]"
                  style={{ width: `max(2px, ${at(row.value)})` }}
                />
                <span
                  className="absolute top-1/2 -translate-y-1/2 pl-1.5 text-xs whitespace-nowrap text-fd-foreground tabular-nums"
                  style={{ left: at(row.value) }}
                >
                  {format(row.value, unit)}
                </span>
              </Track>
            </li>
          );
        })}
        <li
          aria-hidden
          className="grid grid-cols-1 gap-x-4 px-2 sm:grid-cols-[minmax(0,15rem)_1fr]"
        >
          <span className="max-sm:hidden" />
          <Track height={reference ? "h-10" : "h-6"}>
            {axis.ticks.map((t) => (
              <span
                key={t}
                className="absolute top-0 -translate-x-1/2 text-xs whitespace-nowrap text-fd-muted-foreground tabular-nums"
                style={{ left: at(t) }}
              >
                {unit === "MiB" && t !== axis.ticks.at(-1)
                  ? t.toLocaleString("en-US")
                  : format(t, unit)}
              </span>
            ))}
            {reference && (
              <span
                className="absolute top-5 -translate-x-1/2 text-xs whitespace-nowrap text-fd-muted-foreground"
                style={{ left: at(reference.value) }}
              >
                {reference.label}: {format(reference.value, unit)}
              </span>
            )}
          </Track>
        </li>
      </ul>
    </figure>
  );
}

/** The plotting area of a row. The right margin leaves room for the longest value label. */
function Track({ children, height = "h-8" }: { children: ReactNode; height?: string }) {
  return (
    <span className={`relative block ${height}`}>
      <span className="absolute inset-y-0 right-16 left-0">{children}</span>
    </span>
  );
}

function Gridline({ left }: { left: string }) {
  return <span className="absolute inset-y-0 w-px bg-fd-border" style={{ left }} />;
}

function ReferenceLine({ left }: { left: string }) {
  return (
    <span
      className="absolute inset-y-0 border-l-[1.5px] border-dashed border-fd-muted-foreground"
      style={{ left }}
    />
  );
}

interface Axis {
  ticks: number[];
  /** Where a value sits, from 0 (left) to 1 (right). */
  position: (value: number) => number;
}

/** Times: 0.01 ms to 10 s. Otherwise powers of ten around the values, the lowest below the
 * smallest value so every bar shows. */
function logAxis(rows: BarChartRow[], unit: Unit): Axis {
  const values = rows.map((r) => r.value);
  let lo = Math.floor(Math.log10(Math.min(...values)));
  if (Math.min(...values) / 10 ** lo < 1.5) lo -= 1;
  let hi = Math.ceil(Math.log10(Math.max(...values)));
  if (unit === "ms") {
    lo = Math.min(lo, -2);
    hi = Math.max(hi, 4);
  }
  const ticks = [];
  for (let p = lo; p <= hi; p++) ticks.push(10 ** p);
  return {
    ticks,
    position: (v) => (Math.log10(v) - lo) / (hi - lo),
  };
}

/** From zero to a round number past the largest value (and the reference line). */
function linearAxis(rows: BarChartRow[], reference = 0): Axis {
  const max = Math.max(reference, ...rows.map((r) => r.value));
  const step = niceStep(max / 5);
  const top = Math.ceil(max / step) * step;
  const ticks = [];
  for (let t = 0; t <= top; t += step) ticks.push(t);
  return { ticks, position: (v) => v / top };
}

function niceStep(raw: number): number {
  const p = 10 ** Math.floor(Math.log10(raw));
  const f = raw / p;
  return (f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 ? 2.5 : f <= 5 ? 5 : 10) * p;
}

function format(value: number, unit: Unit): string {
  if (unit === "MiB") return `${Math.round(value).toLocaleString("en-US")} MiB`;
  if (value >= 1000) return `${trim(value / 1000)} s`;
  if (value >= 10) return `${Math.round(value)} ms`;
  if (value >= 0.1) return `${trim(value)} ms`;
  return `${value} ms`;
}

/** One decimal, without a trailing ".0". */
function trim(n: number): string {
  return n.toFixed(1).replace(/\.0$/, "");
}
